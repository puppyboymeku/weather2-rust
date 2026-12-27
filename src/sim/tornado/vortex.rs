//! Vortex math for tornadoes: the cyclonic Rankine swirl, the vortex reach
//! that scales with the funnel, the suction vortices of violent tornadoes,
//! the downshear funnel lean and the loft of loose objects caught by a funnel.

use crate::sim::funnel_geom::FunnelGeometry;
use crate::sim::math::V3;
use crate::sim::storm::{Storm, STATE_FORMING, STATE_STAGE3, STATE_STAGE5};

/// Horizontal wind of a cyclonic Rankine vortex with inward inflow: the
/// radial inflow `pull_xz` points at the funnel axis, and the tangential wind
/// from [`cyclonic_swirl`] turns counter-clockwise seen from above. The
/// inflow fades out inside the vortex core (see [`inflow_profile`]), so an
/// entity the inflow brought to the wall circles the funnel instead of
/// falling straight into the calm eye. At the east point of the funnel the
/// result always turns north (-z) when there is any swirl.
pub(super) fn vortex_velocity_xz(
    dx: f64,
    dz: f64,
    pull_xz: f64,
    core_radius: f64,
    swirl_speed: f64,
) -> [f64; 2] {
    let r = (dx * dx + dz * dz).sqrt();
    if r < 1.0e-4 {
        return [0.0, 0.0];
    }
    let inflow = -pull_xz * inflow_profile(r, core_radius) / r;
    let swirl = cyclonic_swirl(dx, dz, core_radius, swirl_speed);
    [dx * inflow + swirl[0], dz * inflow + swirl[1]]
}

/// Fraction of the inward pull that reaches a point at radius `r` from a
/// vortex core of radius `wall`: full pull at and outside the wall, fading to
/// nothing inside 0.35 of the wall. The eye stays calm, and an entity pulled
/// onto the funnel wall keeps circling it with the swirl instead of being
/// sucked straight to the axis.
fn inflow_profile(r: f64, wall: f64) -> f64 {
    if wall <= 0.0 {
        return 1.0;
    }
    let x = ((r / wall - 0.35) / 0.65).clamp(0.0, 1.0);
    x * x
}

/// Peak tangential wind added by the Rankine vortex, in blocks per tick.
pub(super) const RANKINE_MAX_SPEED: f32 = 0.20;

/// Intensity factor of a storm stage: 0 while forming, rising evenly to 1 at
/// stage 5. Scales the swirl and the loose-object loft.
pub(crate) fn intensity_amp(stage: i32) -> f32 {
    ((stage - STATE_FORMING) as f32 / (STATE_STAGE5 - STATE_FORMING) as f32).clamp(0.0, 1.0)
}

/// Swirl and lift strength for intensity `grab_amp`: 0.35 while forming, 1.0
/// at stage 5. The entity pull keeps its original formula and does not use it.
pub(crate) fn intensity_scale(grab_amp: f32) -> f64 {
    0.35 + 0.65 * grab_amp.clamp(0.0, 1.0) as f64
}

/// Minimum ticks a picked-up block, mob or player must revolve with the
/// funnel before it can be slung out. The time is tied to the storm's speed:
/// a stronger stage has a faster swirl and updraft and keeps its catch longer,
/// from about 2.4 s at forming to about 5.2 s at F5 (babies and sharknadoes
/// are shorter, pets never sling). This guarantees a visible ride around the
/// funnel before the throw.
pub(super) fn minimum_orbit_ticks(s: &Storm) -> i64 {
    if s.pet {
        return 0;
    }
    let amp = intensity_amp(s.level_cur_intensity_stage) as f64;
    let (base, extra) = if s.baby {
        (22.0, 20.0)
    } else if s.sharknado {
        (32.0, 40.0)
    } else {
        (48.0, 56.0)
    };
    (base + extra * amp).round() as i64
}

/// Height above the storm base where the updraft fades out, in blocks: 175
/// for normal tornadoes, 15 for baby tornadoes and 4 for pet tornadoes.
pub(super) fn updraft_height(s: &Storm) -> f64 {
    if s.pet {
        4.0
    } else if s.baby {
        15.0
    } else {
        50.0 * 3.5
    }
}

/// Height fraction of a point at `y` above the storm base: 0 at the base,
/// rising to 1 at the top of the updraft and clamped beyond it.
pub(super) fn height_fraction(s: &Storm, y: f64) -> f64 {
    ((y - s.pos_base_formation[1]).max(0.1) / updraft_height(s)).clamp(0.0, 1.0)
}

/// Tangential swirl speed of a tornado at height fraction `height_frac` above
/// its base, for intensity `grab_amp` (0 forming, 1 at stage 5) and a suction
/// vortex `boost`: the Rankine peak speed, weaker while the storm forms and
/// weaker with height.
pub(super) fn rankine_swirl_speed(grab_amp: f32, height_frac: f32, boost: f64) -> f64 {
    RANKINE_MAX_SPEED as f64
        * intensity_scale(grab_amp)
        * (1.0 - 0.45 * height_frac.clamp(0.0, 1.0) as f64)
        * boost
}

/// Reach of the vortex pull and the updraft, as a multiple of the funnel base
/// radius (the funnel wall radius at the ground).
const REACH_PER_BASE_RADIUS: f64 = 2.0;
/// Smallest reach of the vortex for a normal tornado, blocks: a thin F1 funnel
/// (base radius 15, twice is 30) still pulls and lifts entities within 36
/// blocks.
const MIN_VORTEX_REACH: f64 = 36.0;

/// Reach of the vortex for entities, blocks: `[horizontal pull, updraft]`.
/// The reach grows with the funnel: twice its base radius, at least
/// [`MIN_VORTEX_REACH`] blocks, and capped by the storm's configured pull
/// ranges (120 and 90 blocks for a normal tornado, 20 and 5 for a baby
/// tornado). An F2 funnel (base radius 20) pulls and lifts within 40 blocks
/// and an F5 (base radius 45) within 90, instead of the old 120 and 90 blocks
/// for every tornado.
pub(super) fn vortex_reach(s: &Storm, geom: &FunnelGeometry) -> [f64; 2] {
    let (xz_max, y_max) = match s.tornado.as_ref() {
        Some(t) => (
            t.config.entity_pull_dist_xz as f64,
            t.config.entity_pull_dist_xz_for_y as f64,
        ),
        None => (0.0, 0.0),
    };
    let reach = (geom.base_r() * REACH_PER_BASE_RADIUS).max(MIN_VORTEX_REACH);
    [reach.min(xz_max), reach.min(y_max)]
}

/// Horizontal vortex force on an entity at `pos`: the inward pull scaled by
/// `pull_strength` and the vortex reach, plus the cyclonic wind of the
/// funnel: the Rankine swirl with the suction surges of violent tornadoes.
/// The vortex core is the drawn funnel wall at the entity height (the same
/// cone the funnel particles and debris use), so the strongest wind and the
/// suction vortex surges sit on the visible funnel wall at every stage,
/// height and rope-out state. The swirl is full inside the wall and fades to
/// nothing between the wall and the end of the reach, so outside the wall no
/// wind reaches past the reach instead of dragging entities from far away;
/// the pull stops at the reach at every height. High in the funnel the drawn
/// wall is wider than the reach, and there the cone still swirls inside its
/// wall. Returns `[x, z]`; zero on the axis and beyond the reach outside the
/// wall.
pub(super) fn vortex_force_xz(
    s: &Storm,
    geom: &FunnelGeometry,
    pos: V3,
    pull_strength: f64,
) -> [f64; 2] {
    let center = s.get_funnel_center(pos);
    let dx = pos[0] - center[0];
    let dz = pos[2] - center[2];
    let r = (dx * dx + dz * dz).sqrt();
    let [reach_xz, _] = vortex_reach(s, geom);
    let grab_amp = intensity_amp(s.level_cur_intensity_stage);
    let pull_xz = pull_strength * ((reach_xz - r) / reach_xz.max(0.001)).max(0.0);
    let height_frac = height_fraction(s, pos[1]) as f32;
    let core_radius = geom.wall_radius(pos[1]).max(0.5);
    let swirl_boost = suction_vortex_factor(
        s.level_cur_intensity_stage,
        s.suction_spin_deg,
        dx,
        dz,
        core_radius,
    );
    let swirl_speed = rankine_swirl_speed(grab_amp, height_frac, swirl_boost);
    let fade = if r <= core_radius {
        1.0
    } else {
        ((reach_xz - r) / (reach_xz - core_radius).max(0.001)).clamp(0.0, 1.0)
    };
    vortex_velocity_xz(dx, dz, pull_xz, core_radius, swirl_speed * fade)
}

/// Tangential wind of a Rankine vortex at horizontal offset `(dx, dz)` from
/// the funnel axis: counter-clockwise seen from above (cyclonic in the
/// northern hemisphere, as almost all tornadoes are). The speed grows
/// linearly from calm at the eye to `max_speed` at the core radius `r0`, then
/// falls as `r0 / r` outside it.
fn cyclonic_swirl(dx: f64, dz: f64, r0: f64, max_speed: f64) -> [f64; 2] {
    let r = (dx * dx + dz * dz).sqrt();
    if r < 1.0e-4 || r0 <= 0.0 || max_speed <= 0.0 {
        return [0.0, 0.0];
    }
    let speed = max_speed * rankine_profile(r, r0);
    let [tx, tz] = cyclonic_tangent(dx, dz);
    [tx * speed, tz * speed]
}

/// Rankine radial wind profile of a vortex with wall radius `wall`: 0 at the
/// calm eye, rising linearly to 1 at the wall, then falling as `wall / r`.
pub(crate) fn rankine_profile(r: f64, wall: f64) -> f64 {
    if wall <= 0.0 || r <= 0.0 {
        0.0
    } else if r <= wall {
        r / wall
    } else {
        wall / r
    }
}

/// Unit tangent of the cyclonic swirl at offset `(dx, dz)` from the vortex
/// axis: counter-clockwise seen from above, so north (-z) at the east point
/// (dx > 0, dz = 0). Zero at the axis.
pub(crate) fn cyclonic_tangent(dx: f64, dz: f64) -> [f64; 2] {
    let r = (dx * dx + dz * dz).sqrt();
    if r < 1.0e-4 {
        [0.0, 0.0]
    } else {
        [dz / r, -dx / r]
    }
}

/// Speed the funnel gives an entity it slingshots out, blocks per tick before
/// the stage intensity scale: outward from the axis, along the cyclonic
/// tangent, and the upward toss.
const SLING_OUT_SPEED: f64 = 1.8;
const SLING_TANGENT_SPEED: f64 = 2.4;
const SLING_UP_SPEED: f64 = 0.65;
/// Top slice of the funnel, as a fraction of its span below the cloud base,
/// where a carried entity is slung out.
pub(super) const SLING_TOP_FRACTION: f64 = 0.12;
/// Extra radius beyond the funnel wall within which an entity still counts
/// as inside the funnel for the sling.
const SLING_WALL_PAD: f64 = 8.0;

/// Velocity the funnel of storm `s` gives an entity it slingshots out at
/// `pos`, or `None` while the entity is not in the sling zone. The rotational
/// force of the vortex carries an entity around the funnel wall and up the
/// column; when it reaches the top of the column (within
/// [`SLING_TOP_FRACTION`] of the span below the cloud base) inside the funnel
/// wall, the funnel throws it along the cyclonic tangent and outward from the
/// axis, with a small upward toss, so it leaves the funnel. The throw grows
/// with the storm stage. Pets never sling, and a storm without a funnel
/// leaves the entity alone.
pub(super) fn funnel_sling_velocity(s: &Storm, geom: &FunnelGeometry, pos: V3) -> Option<V3> {
    if s.pet || s.tornado.is_none() {
        return None;
    }
    if pos[1] < geom.top_y() - geom.span() * SLING_TOP_FRACTION {
        return None;
    }
    let center = s.get_funnel_center(pos);
    let dx = pos[0] - center[0];
    let dz = pos[2] - center[2];
    let r = (dx * dx + dz * dz).sqrt();
    if r > geom.wall_radius(pos[1]) + SLING_WALL_PAD {
        return None;
    }
    // Radial unit (outward) and cyclonic tangent; on the axis the side is
    // arbitrary, so throw east with the cyclonic tangent (north) that goes
    // with it.
    let (rx, rz, tx, tz) = if r < 0.5 {
        (1.0, 0.0, 0.0, -1.0)
    } else {
        let rx = dx / r;
        let rz = dz / r;
        (rx, rz, rz, -rx)
    };
    let scale = intensity_scale(intensity_amp(s.level_cur_intensity_stage));
    Some([
        (rx * SLING_OUT_SPEED + tx * SLING_TANGENT_SPEED) * scale,
        SLING_UP_SPEED * scale,
        (rz * SLING_OUT_SPEED + tz * SLING_TANGENT_SPEED) * scale,
    ])
}

/// Number of suction vortices in a violent tornado (F3 and stronger).
pub(crate) const SUCTION_VORTICES: usize = 3;

/// How much a suction vortex speeds up the swirl at its center, as a
/// fraction of the plain vortex speed.
pub(super) const SUCTION_BOOST: f64 = 0.35;

/// Radial position of the suction vortices as a fraction of the core radius.
pub(super) const SUCTION_RADIAL: f64 = 0.8;

/// Half-width of a suction vortex as a fraction of the core radius: the
/// swirl boost and the dust column fade to nothing this far from its center.
pub(super) const SUCTION_WIDTH: f64 = 0.4;

/// How far the suction vortices turn around the funnel axis each tick, in
/// degrees. The swirl boost and the visual dust columns share this phase.
pub(crate) const SUCTION_SPIN_DEG: f32 = 2.5;

/// Azimuth of suction vortex `vortex` around the funnel axis at rotation
/// phase `spin_deg`: degrees counter-clockwise on a map (north up) from east
/// (+x). The vortices are evenly spaced and turn with the main swirl.
fn suction_azimuth(spin_deg: f64, vortex: usize) -> f64 {
    spin_deg + vortex as f64 * 360.0 / SUCTION_VORTICES as f64
}

/// Offset `(dx, dz)` and particle column radius of suction vortex `vortex`
/// from the funnel axis at rotation phase `spin_deg`, for a funnel wall radius
/// `axis_radius`. The dust columns drawn by `fx::funnel` use this geometry, so
/// they sit on the swirl boost of [`suction_vortex_factor`]: the vortices turn
/// counter-clockwise with the funnel, are evenly spaced, sit at
/// [`SUCTION_RADIAL`] of the funnel radius and are [`SUCTION_WIDTH`] of the
/// funnel radius wide.
pub(crate) fn suction_vortex(spin_deg: f64, axis_radius: f64, vortex: usize) -> (f64, f64, f64) {
    let orbit = axis_radius * SUCTION_RADIAL;
    let a = suction_azimuth(spin_deg, vortex).to_radians();
    (a.cos() * orbit, -a.sin() * orbit, axis_radius * SUCTION_WIDTH)
}

/// Swirl speed factor from the suction vortices of a violent tornado at
/// rotation phase `spin_deg`: 1.0 for F0 to F2 and for the eye, more than 1.0
/// near the funnel wall on the azimuth of each suction vortex, and 1.0
/// between them. The boost peaks at [`SUCTION_RADIAL`] of the core radius and
/// fades to nothing [`SUCTION_WIDTH`] of the core radius to either side, so
/// entities circling the funnel get three surges per turn.
pub(super) fn suction_vortex_factor(
    stage: i32,
    spin_deg: f32,
    dx: f64,
    dz: f64,
    core_radius: f64,
) -> f64 {
    if stage < STATE_STAGE3 || core_radius <= 0.0 {
        return 1.0;
    }
    let r = (dx * dx + dz * dz).sqrt();
    if r < 1.0e-6 {
        return 1.0;
    }
    let radial = (1.0
        - ((r - core_radius * SUCTION_RADIAL) / (core_radius * SUCTION_WIDTH)).abs())
    .clamp(0.0, 1.0);
    if radial <= 0.0 {
        return 1.0;
    }
    // Vortex 0 sits at map azimuth `spin_deg`; `theta = atan2(dz, dx)` is the
    // clockwise angle from east, so the peak is at `theta = -phase`.
    let theta = dz.atan2(dx);
    let phase = (spin_deg as f64).to_radians();
    let azimuth = 0.5 + 0.5 * (SUCTION_VORTICES as f64 * (theta + phase)).cos();
    1.0 + SUCTION_BOOST * radial * azimuth
}

/// Downshear lean of a funnel: the cloud base is displaced along the storm
/// motion by vertical wind shear, while the ground contact stays on the
/// vortex axis. A roping-out funnel leans more. Returns the horizontal offset
/// at the cloud base in blocks.
pub(crate) fn funnel_tilt(motion: V3, total_height: f64, rope_out: f32) -> [f64; 2] {
    let len = (motion[0] * motion[0] + motion[2] * motion[2]).sqrt();
    if len < 1.0e-6 || total_height <= 0.0 {
        return [0.0, 0.0];
    }
    let rope = rope_out.clamp(0.3, 1.0) as f64;
    let lean = (total_height * 0.14 * (1.0 + 2.0 * (1.0 - rope))).min(total_height * 0.30);
    [motion[0] / len * lean, motion[2] / len * lean]
}

/// Extra reach of a funnel for loose objects beyond its wall radius. The loft
/// fades out over the last wall radius and stops at twice the wall radius plus
/// this pad.
const LOFT_REACH_PAD: f64 = 4.0;
/// Updraft on a loose object at the foot of a full-strength funnel, blocks per
/// tick, before the height fade.
const LOFT_LIFT: f64 = 0.45;
/// Largest inward pull the funnel adds to a loose object, blocks per tick.
const LOFT_INFLOW: f64 = 0.12;

/// Velocity the funnel of storm `s` gives a loose object (dropped item or
/// experience orb) at `pos`, or `None` when the object is outside the funnel
/// reach, below its bottom or above the cloud base. The object spirals around
/// the funnel wall with the cyclonic Rankine swirl and the suction vortices,
/// is pulled inward and rises on the updraft; the loft fades out with height
/// and toward the edge of the reach. Pets and firenadoes do not lift objects.
pub(crate) fn funnel_loft_velocity(
    s: &Storm,
    geom: &FunnelGeometry,
    pos: V3,
) -> Option<[f64; 3]> {
    if s.pet || s.is_firenado || s.tornado.is_none() {
        return None;
    }
    if pos[1] < geom.ground_y() - 1.0 || pos[1] > geom.top_y() {
        return None;
    }
    let center = s.get_funnel_center(pos);
    let dx = pos[0] - center[0];
    let dz = pos[2] - center[2];
    let r = (dx * dx + dz * dz).sqrt();
    let core = geom.wall_radius(pos[1]).max(0.5);
    let reach = core * 2.0 + LOFT_REACH_PAD;
    if r > reach {
        return None;
    }
    // Full strength up to the wall radius plus the pad, then fade to nothing
    // at the edge of the reach.
    let weight = ((reach - r) / core.max(2.0)).clamp(0.0, 1.0);
    let grab_amp = intensity_amp(s.level_cur_intensity_stage);
    let height_frac = height_fraction(s, pos[1]);
    let boost = suction_vortex_factor(
        s.level_cur_intensity_stage,
        s.suction_spin_deg,
        dx,
        dz,
        core,
    );
    let swirl = rankine_swirl_speed(grab_amp, height_frac as f32, boost);
    let inflow = LOFT_INFLOW * (0.3 + 0.7 * grab_amp as f64) * weight;
    let [vx, vz] = vortex_velocity_xz(dx, dz, inflow, core, swirl * weight);
    let lift = LOFT_LIFT * intensity_scale(grab_amp) * (1.0 - height_frac) * weight;
    Some([vx, lift, vz])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::storm::STATE_STAGE2;

    fn loft_storm() -> Storm {
        let mut s = Storm::new(2, [0.0, 264.0, 0.0], 0);
        s.level_cur_intensity_stage = STATE_STAGE2;
        s.level_cur_stages_intensity = 1.0;
        s.pos_base_formation = [0.0, 64.0, 0.0];
        s.pos_ground = [0.0, 64.0, 0.0];
        s.ensure_tornado();
        s
    }

    #[test]
    fn funnel_loft_turns_inward_and_lifts_loose_objects_on_the_wall() {
        let s = loft_storm();
        let geom = FunnelGeometry::of(&s);
        let y = 70.0;
        let core = geom.wall_radius(y).max(0.5);
        let center = s.get_funnel_center([core, y, 0.0]);
        // Just east of the axis at the funnel wall: inward (west) and north.
        let pos = [center[0] + core, y, center[2]];
        let v = funnel_loft_velocity(&s, &geom, pos).expect("inside the funnel reach");
        assert!(v[0] < 0.0, "pulled inward: {v:?}");
        assert!(v[2] < 0.0, "turns north at the east point: {v:?}");
        assert!(v[1] > 0.0, "lifted by the updraft: {v:?}");
        // In the eye there is no horizontal wind, but the updraft still lifts.
        let eye = funnel_loft_velocity(&s, &geom, [center[0], y, center[2]]).expect("in the eye");
        assert!(eye[0].abs() < 1e-12 && eye[2].abs() < 1e-12, "calm eye: {eye:?}");
        assert!(eye[1] > 0.0, "lift in the eye: {eye:?}");
        // Far outside the reach and above the cloud base the loft is off.
        assert!(funnel_loft_velocity(&s, &geom, [500.0, y, 0.0]).is_none());
        assert!(funnel_loft_velocity(&s, &geom, [center[0], 300.0, center[2]]).is_none());
        // A funnel that still hangs in the air does not lift ground objects.
        let mut forming = loft_storm();
        forming.level_cur_intensity_stage = STATE_FORMING;
        forming.forming_strength = 0.2;
        let fgeom = FunnelGeometry::of(&forming);
        assert!(fgeom.ground_y() > 100.0);
        assert!(funnel_loft_velocity(&forming, &fgeom, [0.0, 70.0, 0.0]).is_none());
        // Pets and firenadoes leave loose objects to the normal wind.
        let mut pet = loft_storm();
        pet.pet = true;
        let pgeom = FunnelGeometry::of(&pet);
        assert!(funnel_loft_velocity(&pet, &pgeom, [0.0, 70.0, 0.0]).is_none());
        let mut fire = loft_storm();
        fire.is_firenado = true;
        let ig = FunnelGeometry::of(&fire);
        assert!(funnel_loft_velocity(&fire, &ig, [0.0, 70.0, 0.0]).is_none());
    }

    #[test]
    fn funnel_loft_fades_with_height_and_ropes_in_with_the_funnel() {
        let mag = |v: [f64; 3]| (v[0] * v[0] + v[2] * v[2]).sqrt();
        let s = loft_storm();
        let geom = FunnelGeometry::of(&s);
        let y = 70.0;
        let core = geom.wall_radius(y).max(0.5);
        let center = s.get_funnel_center([core, y, 0.0]);
        // Reach ends at twice the wall radius plus the pad.
        let reach = core * 2.0 + LOFT_REACH_PAD;
        let at = |r: f64| [center[0] + r, y, center[2]];
        assert!(funnel_loft_velocity(&s, &geom, at(reach + 0.01)).is_none());
        let wall = funnel_loft_velocity(&s, &geom, at(core)).expect("at the wall");
        let edge = funnel_loft_velocity(&s, &geom, at(reach - 0.1)).expect("at the edge");
        assert!(mag(wall) > mag(edge) * 5.0, "fades toward the edge: {wall:?} {edge:?}");
        // Updraft is strongest near the ground and weaker high in the funnel.
        let high_y = 180.0;
        let hc = s.get_funnel_center([0.0, high_y, 0.0]);
        let high_pos = [hc[0] + geom.wall_radius(high_y), high_y, hc[2]];
        let high = funnel_loft_velocity(&s, &geom, high_pos).expect("high in the funnel");
        assert!(wall[1] > high[1], "lift fades with height: {wall:?} {high:?}");
        // A roped-out funnel is narrower, so its reach shrinks with the wall.
        let mut roped = loft_storm();
        roped.rope_live = 0.5;
        if let Some(t) = roped.tornado.as_mut() {
            t.config.radius_of_base = (t.config.radius_of_base * 0.5).max(2.0);
        }
        let rgeom = FunnelGeometry::of(&roped);
        let rcore = rgeom.wall_radius(y).max(0.5);
        assert!(rcore < core);
        let rcenter = roped.get_funnel_center([rcore, y, 0.0]);
        let outside = [
            rcenter[0] + rcore * 2.0 + LOFT_REACH_PAD + 0.5,
            y,
            rcenter[2],
        ];
        assert!(funnel_loft_velocity(&roped, &rgeom, outside).is_none());
        // Speeds stay inside the promised fractions.
        assert!(wall[1] <= LOFT_LIFT + 1e-9);
        assert!(mag(wall) <= RANKINE_MAX_SPEED as f64 * 1.35 + LOFT_INFLOW + 1e-9);
    }

    #[test]
    fn inflow_fades_inside_the_core_so_entities_circle_the_wall() {
        // At the wall the full inward pull applies.
        let wall = vortex_velocity_xz(10.0, 0.0, 0.2, 10.0, 0.0);
        assert!((wall[0] + 0.2).abs() < 1e-12, "wall pull: {wall:?}");
        // At 0.8 of the wall most of the pull remains, but less than full.
        let inner = vortex_velocity_xz(8.0, 0.0, 0.2, 10.0, 0.0);
        assert!(inner[0] < -0.05 && inner[0] > -0.2, "gentler pull: {inner:?}");
        // Deep inside 0.35 of the wall the inflow is gone: the eye stays calm
        // and only the swirl remains, so an entity circles the wall instead of
        // collapsing onto the axis.
        let eye = vortex_velocity_xz(3.0, 0.0, 0.2, 10.0, 0.08);
        assert!(eye[0].abs() < 1e-12, "no inflow deep in the core: {eye:?}");
        assert!(eye[1] < 0.0, "still swirls: {eye:?}");
        // Outside the wall the full pull is back.
        let out = vortex_velocity_xz(20.0, 0.0, 0.2, 10.0, 0.0);
        assert!((out[0] + 0.2).abs() < 1e-12, "outside pull: {out:?}");
    }

    /// A fresh funnel storm at `stage` with the live tornado config.
    fn reach_storm(stage: i32) -> Storm {
        let mut s = Storm::new(1, [0.0, 264.0, 0.0], 0);
        s.level_cur_intensity_stage = stage;
        s.level_cur_stages_intensity = 1.0;
        s.pos_base_formation = [0.0, 64.0, 0.0];
        s.pos_ground = [0.0, 64.0, 0.0];
        s.ensure_tornado();
        s
    }

    #[test]
    fn vortex_reach_scales_with_the_funnel_base_radius() {
        // F1: base radius 15, twice is 30, raised to the 36 block floor.
        let f1 = reach_storm(crate::sim::storm::STATE_STAGE1);
        let g1 = FunnelGeometry::of(&f1);
        assert!((g1.base_r() - 15.0).abs() < 1e-9, "F1 base {}", g1.base_r());
        assert_eq!(vortex_reach(&f1, &g1), [36.0, 36.0]);
        // F2: base radius 20, so the pull and the updraft reach 40 blocks, not
        // the old 120 and 90.
        let f2 = reach_storm(STATE_STAGE2);
        let g2 = FunnelGeometry::of(&f2);
        assert!((g2.base_r() - 20.0).abs() < 1e-9, "F2 base {}", g2.base_r());
        assert_eq!(vortex_reach(&f2, &g2), [40.0, 40.0]);
        // F5: base radius 45, twice is 90, the updraft range.
        let f5 = reach_storm(STATE_STAGE5);
        let g5 = FunnelGeometry::of(&f5);
        assert!((g5.base_r() - 45.0).abs() < 1e-9, "F5 base {}", g5.base_r());
        assert_eq!(vortex_reach(&f5, &g5), [90.0, 90.0]);
        // A storm config that asks for less caps the reach.
        let mut capped = f2.clone();
        capped.tornado.as_mut().unwrap().config.entity_pull_dist_xz = 25.0;
        capped.tornado.as_mut().unwrap().config.entity_pull_dist_xz_for_y = 30.0;
        assert_eq!(vortex_reach(&capped, &g2), [25.0, 30.0]);
        // A baby tornado keeps its own short ranges (20 and 5 blocks).
        let mut baby = Storm::new(1, [0.0, 264.0, 0.0], 0);
        baby.baby = true;
        baby.level_cur_intensity_stage = STATE_STAGE2;
        baby.pos_base_formation = [0.0, 64.0, 0.0];
        baby.pos_ground = [0.0, 64.0, 0.0];
        baby.ensure_tornado();
        let gb = FunnelGeometry::of(&baby);
        assert_eq!(vortex_reach(&baby, &gb), [20.0, 5.0]);
    }

    #[test]
    fn vortex_wind_stops_at_the_reach() {
        let s = reach_storm(STATE_STAGE2);
        let g = FunnelGeometry::of(&s);
        // Inside the 40 block reach the east point is pulled in and turns north.
        let inside = vortex_force_xz(&s, &g, [30.0, 70.0, 0.0], 0.2);
        assert!(
            inside[0] < 0.0 && inside[1] < 0.0,
            "cyclonic inside the reach: {inside:?}"
        );
        // Just beyond the reach there is no wind at all.
        assert_eq!(vortex_force_xz(&s, &g, [41.0, 70.0, 0.0], 0.2), [0.0, 0.0]);
        // An F5 funnel reaches out to 90 blocks: 60 blocks out it still turns
        // north and pulls in, 95 blocks out nothing moves.
        let f5 = reach_storm(STATE_STAGE5);
        let g5 = FunnelGeometry::of(&f5);
        let far = vortex_force_xz(&f5, &g5, [60.0, 70.0, 0.0], 0.2);
        assert!(far[0] < 0.0 && far[1] < 0.0, "F5 wind at 60 blocks: {far:?}");
        assert_eq!(vortex_force_xz(&f5, &g5, [95.0, 70.0, 0.0], 0.2), [0.0, 0.0]);
        // High in an F2 funnel the drawn wall (57 blocks at y=250) is wider
        // than the 40 block reach. Inside the wall the swirl still fills the
        // cone, but the inward pull has stopped: east of the axis only the
        // northward swirl is left, with no inward part.
        let upper = vortex_force_xz(&s, &g, [45.0, 250.0, 0.0], 0.2);
        assert!(upper[0].abs() < 1e-12, "no pull beyond the reach up high: {upper:?}");
        assert!(upper[1] < 0.0, "swirl fills the wide top of the cone: {upper:?}");
    }

    #[test]
    fn intensity_factors_scale_from_forming_to_stage_five() {
        use crate::sim::storm::{STATE_NORMAL, STATE_STAGE4};
        assert_eq!(intensity_amp(STATE_NORMAL), 0.0);
        assert_eq!(intensity_amp(STATE_FORMING), 0.0);
        assert_eq!(intensity_amp(STATE_STAGE5), 1.0);
        assert_eq!(intensity_amp(STATE_STAGE5 + 3), 1.0);
        let mid = intensity_amp(STATE_STAGE4);
        assert!(mid > 0.0 && mid < 1.0);
        assert!(intensity_amp(STATE_STAGE4 + 1) > mid);
        for amp in [0.0, mid, 1.0] {
            let scale = intensity_scale(amp);
            assert!(scale >= 0.35 && scale <= 1.0);
        }
        assert!((intensity_scale(0.0) - 0.35).abs() < 1e-12);
        assert!((intensity_scale(1.0) - 1.0).abs() < 1e-12);
        let normal = loft_storm();
        let mut baby = loft_storm();
        baby.baby = true;
        let mut pet = loft_storm();
        pet.pet = true;
        assert_eq!(updraft_height(&normal), 175.0);
        assert_eq!(updraft_height(&baby), 15.0);
        assert_eq!(updraft_height(&pet), 4.0);
        // Height fraction is 0 at the base and 1 at the top of the updraft.
        let base = normal.pos_base_formation[1];
        assert!(height_fraction(&normal, base) < 0.01);
        assert_eq!(height_fraction(&normal, base + 175.0), 1.0);
        assert_eq!(height_fraction(&normal, base + 400.0), 1.0);
        assert_eq!(height_fraction(&baby, base + 15.0), 1.0);
        assert_eq!(height_fraction(&pet, base + 4.0), 1.0);
    }

    #[test]
    fn rankine_swirl_is_calm_in_the_eye_and_cyclonic() {
        // Calm at the center.
        assert_eq!(cyclonic_swirl(0.0, 0.0, 10.0, 0.2), [0.0, 0.0]);
        // At the east point the wind blows north (-z): counter-clockwise.
        let east = cyclonic_swirl(10.0, 0.0, 10.0, 0.2);
        assert!(east[0].abs() < 1e-12);
        assert!((east[1] + 0.2).abs() < 1e-12);
        // At the north point (dz < 0) the wind blows west (-x).
        let north = cyclonic_swirl(0.0, -10.0, 10.0, 0.2);
        assert!((north[0] + 0.2).abs() < 1e-12);
        assert!(north[1].abs() < 1e-12);
        // Inside the core the speed grows linearly: half radius, half speed.
        let half = cyclonic_swirl(5.0, 0.0, 10.0, 0.2);
        assert!((half[1] + 0.1).abs() < 1e-12);
        // Outside the core the speed falls as r0 / r: double radius, half speed.
        let double = cyclonic_swirl(20.0, 0.0, 10.0, 0.2);
        assert!((double[1] + 0.1).abs() < 1e-12);
        // Speed peaks at the core radius.
        let wall = cyclonic_swirl(10.0, 0.0, 10.0, 0.2);
        let inside = cyclonic_swirl(9.0, 0.0, 10.0, 0.2);
        let outside = cyclonic_swirl(11.0, 0.0, 10.0, 0.2);
        assert!(wall[1].abs() > inside[1].abs());
        assert!(wall[1].abs() > outside[1].abs());
    }

    #[test]
    fn funnel_leans_downshear_and_more_when_roping_out() {
        // No motion means an upright funnel.
        assert_eq!(funnel_tilt([0.0, 0.0, 0.0], 150.0, 1.0), [0.0, 0.0]);
        // Motion along +x leans the cloud base toward +x by 14% of the height.
        let lean = funnel_tilt([0.2, 0.0, 0.0], 150.0, 1.0);
        assert!((lean[0] - 21.0).abs() < 1e-9);
        assert!(lean[1].abs() < 1e-9);
        // Only the horizontal direction of the motion matters.
        let fast = funnel_tilt([0.4, 0.0, 0.0], 150.0, 1.0);
        assert!((fast[0] - 21.0).abs() < 1e-9);
        // A roping-out funnel leans further, up to the 30% cap.
        let rope = funnel_tilt([0.0, 0.0, 1.0], 150.0, 0.5);
        assert!((rope[1] - 42.0).abs() < 1e-9);
        let capped = funnel_tilt([0.0, 0.0, 1.0], 150.0, 0.0);
        assert!((capped[1] - 45.0).abs() < 1e-9);
    }

    #[test]
    fn drawn_suction_vortex_sits_on_the_swirl_boost() {
        // Vortex 0 at phase 10 turns counter-clockwise off due east and gets
        // the full swirl boost: same phase, same radius, same width.
        let (nx, nz, r) = suction_vortex(10.0, 20.0, 0);
        assert!(nx > 0.0 && nz < -0.5, "spin step: ({nx}, {nz})");
        assert!((nx.hypot(nz) - 16.0).abs() < 1e-9);
        assert!((r - 8.0).abs() < 1e-9);
        let boost = suction_vortex_factor(STATE_STAGE3, 10.0, nx, nz, 20.0);
        assert!((boost - (1.0 + SUCTION_BOOST)).abs() < 1e-9, "boost: {boost}");
        // At phase 0 vortex 0 is due east on the east boost peak, and the
        // other two vortices are 120 and 240 degrees around.
        let (dx, dz, _) = suction_vortex(0.0, 20.0, 0);
        assert!(dx > 15.99 && dz.abs() < 1e-9);
        let boost0 = suction_vortex_factor(STATE_STAGE3, 0.0, dx, dz, 20.0);
        assert!((boost0 - (1.0 + SUCTION_BOOST)).abs() < 1e-9);
        let (dx1, dz1, _) = suction_vortex(0.0, 20.0, 1);
        assert!((dx - dx1).hypot(dz - dz1) > 20.0);
        let boost1 = suction_vortex_factor(STATE_STAGE3, 0.0, dx1, dz1, 20.0);
        assert!((boost1 - (1.0 + SUCTION_BOOST)).abs() < 1e-9);
    }

    #[test]
    fn minimum_orbit_time_rises_with_storm_speed_and_skips_pets() {
        let mut s = Storm::new(1, [0.0, 264.0, 0.0], 0);
        s.level_cur_intensity_stage = STATE_FORMING;
        let forming = minimum_orbit_ticks(&s);
        s.level_cur_intensity_stage = STATE_STAGE2;
        let f2 = minimum_orbit_ticks(&s);
        s.level_cur_intensity_stage = STATE_STAGE5;
        let f5 = minimum_orbit_ticks(&s);
        assert!(forming >= 40 && forming <= 55, "forming {forming}");
        assert!(f2 > forming && f5 > f2, "{forming} {f2} {f5}");
        assert!(f5 >= 90 && f5 <= 110, "F5 {f5}");
        // A baby or sharknado is shorter than a full tornado at the same stage.
        let mut baby = Storm::new(2, [0.0, 264.0, 0.0], 0);
        baby.level_cur_intensity_stage = STATE_STAGE5;
        baby.baby = true;
        assert!(minimum_orbit_ticks(&baby) < f5);
        let mut pet = Storm::new(3, [0.0, 264.0, 0.0], 0);
        pet.level_cur_intensity_stage = STATE_STAGE5;
        pet.pet = true;
        assert_eq!(minimum_orbit_ticks(&pet), 0);
    }
}
