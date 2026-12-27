//! Shared shape of a tornado funnel cone: cloud base, ground contact, span,
//! wall radius at a height and the downshear lean of the axis.
//!
//! The funnel particles (`fx::funnel`) and flying block debris (`sim::debris`)
//! read this one cone: the swirl core and the suction surges sit on the drawn
//! wall, and debris follows the funnel lean and reaches the cloud base.

use super::storm::{Storm, STATE_STAGE1};
use super::tornado::funnel_tilt;

/// Height of the cell mesh body above its foot, blocks. The 3D tornado mesh
/// and the particles that wrap it use the same radius helper.
pub(crate) const MESH_BODY_HEIGHT: f64 = 150.0;

/// Time for one full turn of the main bend bow, in ticks (27 s). The two
/// smaller bows run at 1.47 and 0.68 of this period, so the bend changes
/// visibly and never repeats one fixed curve.
pub(crate) const MESH_BEND_PERIOD: f64 = 540.0;

/// Sideways bend of the funnel centre line at height fraction `u` (0 cloud
/// base, 1 foot) and time `t`, blocks, shared by the 3D tornado mesh and the
/// particles that wrap it. Three bows with different periods, heights and
/// turning directions bend the funnel in any direction while staying zero
/// at the cloud base and the foot. The amplitude grows with the span so a
/// tall funnel bends plainly without whipping; it is about 12 blocks at
/// mid-height for a 200-block funnel at the strongest setting.
pub(crate) fn mesh_bend(id: i64, t: f64, span: f64, u: f64) -> (f64, f64) {
    use std::f64::consts::{PI, TAU};
    let u = u.clamp(0.0, 1.0);
    let env = (PI * u).sin().max(0.0);
    if env <= 0.0 {
        return (0.0, 0.0);
    }
    let span = span.max(1.0);
    let amp = (span * 0.060).clamp(2.2, 14.0);
    let idp = id as f64;
    let p1 = TAU * (t / MESH_BEND_PERIOD) + idp * 1.3;
    let p2 = TAU * (t / (MESH_BEND_PERIOD * 1.47)) + idp * 2.1;
    let p3 = TAU * (t / (MESH_BEND_PERIOD * 0.68)) + idp * 0.7;
    let a1 = p1 + 1.4 * u;
    let a2 = p2 + 0.9 * u;
    let a3 = p3 - 1.8 * u;
    let main = amp * env;
    // S-shaped bow: zero at both ends and at mid-height, opposite on each half.
    let side = amp * 0.55 * env * (TAU * u).sin();
    // Faster drift that makes the outline wander between the two bows.
    let drift = amp * 0.32 * env;
    (
        main * a1.cos() + side * a2.cos() + drift * a3.cos(),
        main * a1.sin() + side * a2.sin() + drift * a3.sin(),
    )
}

fn smoothstep(e0: f64, e1: f64, x: f64) -> f64 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Radius of the drawn tornado mesh at height fraction `u` (0 cloud base, 1
/// foot), blocks. `crown_r` is the fixed wide top radius; the top stays at
/// that width, the wall narrows smoothly down to the small flat foot, and no
/// bulge or lobe can make the top pinch in and widen again. A short forming
/// nub grows its top in smoothly with its span.
pub(crate) fn mesh_radius(base_r: f64, crown_r: f64, span: f64, u: f64) -> f64 {
    let span = span.max(1.0);
    let r_foot = base_r * 0.52;
    let body = if crown_r < 20.0 {
        40.0_f64
    } else {
        MESH_BODY_HEIGHT.min(150.0)
    };
    let grow = smoothstep(0.12 * body, body, span);
    let r_top = r_foot + (crown_r.max(r_foot) - r_foot) * grow;
    let u = u.clamp(0.0, 1.0);
    let above_foot = (1.0 - u) * span;
    let t = (above_foot / body).clamp(0.0, 1.0);
    r_foot + (r_top - r_foot) * t.powf(1.55)
}

/// Funnel cone from the cloud base (`s.pos`) down to the ground.
pub(crate) struct FunnelGeometry {
    top_y: f64,
    ground_y: f64,
    span: f64,
    total_h: f64,
    base_r: f64,
    top_r: f64,
    /// Fixed wide top radius of the cell mesh. It does not follow the live
    /// narrowed base, rope-out or stage changes, so the top never shrinks
    /// back down after it has opened.
    crown_r: f64,
    cx: f64,
    cz: f64,
    tilt: [f64; 2],
}

impl FunnelGeometry {
    /// Cone of storm `s`. Before touchdown (FORMING) the bottom hangs at
    /// `forming_strength` of the full height. A decaying storm ropes out: its
    /// funnel narrows at the ground and leans further.
    pub(crate) fn of(s: &Storm) -> Self {
        // The funnel top always starts at the current cloud deck height, so
        // the funnel stretches or shrinks when the Cloud height setting
        // changes instead of ending at a stale storm height.
        let top_y = super::settings::cloud_y();
        let mut ground_y = s.pos_ground[1];
        let mut total_h = (top_y - ground_y).max(24.0);
        if s.pet || s.baby {
            total_h = total_h.min(40.0);
        }
        let stage = s.level_cur_intensity_stage;
        let reach = if stage >= STATE_STAGE1 {
            1.0
        } else {
            // FORMING: the funnel lowers from the cloud as forming strength grows.
            s.forming_strength.clamp(0.15, 1.0) as f64
        };
        let bottom_y = top_y - total_h * reach;
        if bottom_y > ground_y {
            ground_y = ground_y.max(bottom_y);
        }
        let span = (top_y - ground_y).max(1.0);
        // A hurricane draws a much wider wind vortex than a tornado: a broad
        // column, wide at the bottom and wider at the cloud base, around the
        // calm eye. The wall stands where the eyewall wind is strongest, and
        // the foot and crown are both several times wider than a tornado's.
        if s.is_hurricane {
            let eye = s.hurricane_eye_radius();
            let rmax = s.hurricane_max_wind_radius();
            let wall = eye + (rmax - eye) * 0.55;
            let base_r = (wall * 1.9).max(14.0);
            let crown_r = (wall * 3.2).max(base_r * 1.5);
            let tilt = funnel_tilt(s.motion, total_h, 1.0);
            return Self {
                top_y,
                ground_y,
                span,
                total_h,
                base_r,
                top_r: crown_r,
                crown_r,
                cx: s.pos[0],
                cz: s.pos[2],
                tilt,
            };
        }
        // The live base radius of the funnel config (`tick_funnel` keeps it at
        // `base_size / 2 * rope_live`), so the drawn cone, debris and the
        // swirl core narrow smoothly on rope-out instead of jumping.
        let (base_r, increase) = match s.tornado.as_ref() {
            Some(t) => (
                t.config.radius_of_base as f64,
                t.config.radius_increase_per_layer as f64,
            ),
            None => (
                s.get_tornado_base_size() as f64 * 0.5 * s.rope_live as f64,
                0.2,
            ),
        };
        let base_r = base_r.max(2.0);
        let top_r = base_r + increase * total_h;
        // Stable crown of the cell mesh: the widest top the storm's peak
        // stage reaches, using a nominal full-height funnel so terrain height
        // changes, stage changes and rope-out never make the top narrow and
        // widen again. Small pet and baby funnels keep a small crown.
        let peak_stage = s.level_storm_intensity_max.max(s.level_cur_intensity_stage);
        let full_base = s.get_tornado_base_size_at(peak_stage) as f64 * 0.5;
        let nominal_h = if s.pet || s.baby { total_h.min(40.0) } else { 200.0 };
        let full_top = full_base + increase * nominal_h;
        let full_flare = full_top.min(full_base + 0.28 * nominal_h);
        let crown_r = (full_base * 0.85 + full_flare * 0.62).max(base_r * 0.6);
        // Vertical wind shear leans the cloud base downshear; the ground
        // contact stays on the vortex axis. Pets stay upright. The lean reads
        // the live rope factor, so it grows at the same pace as the rope-out.
        let tilt = if s.pet {
            [0.0, 0.0]
        } else {
            funnel_tilt(s.motion, total_h, s.rope_live)
        };
        Self {
            top_y,
            ground_y,
            span,
            total_h,
            base_r,
            top_r,
            crown_r,
            cx: s.pos[0],
            cz: s.pos[2],
            tilt,
        }
    }

    pub(crate) fn top_y(&self) -> f64 {
        self.top_y
    }

    pub(crate) fn ground_y(&self) -> f64 {
        self.ground_y
    }

    pub(crate) fn span(&self) -> f64 {
        self.span
    }

    pub(crate) fn base_r(&self) -> f64 {
        self.base_r
    }

    pub(crate) fn top_r(&self) -> f64 {
        self.top_r
    }

    pub(crate) fn crown_r(&self) -> f64 {
        self.crown_r
    }

    /// Outer radius of the drawn cell mesh at height fraction `u`, blocks.
    pub(crate) fn drawn_radius(&self, u: f64) -> f64 {
        mesh_radius(self.base_r, self.crown_r, self.span, u)
    }

    /// Point `(x, z)` of the leaning funnel axis at height `y`. The ground
    /// contact sits on the storm position and the cloud base leans downshear.
    pub(crate) fn axis(&self, y: f64) -> (f64, f64) {
        let down = ((self.top_y - y) / self.total_h).clamp(0.0, 1.0);
        (
            self.cx + self.tilt[0] * (1.0 - down),
            self.cz + self.tilt[1] * (1.0 - down),
        )
    }

    /// Wall radius of the cone at height `y`: narrow at the ground, widest at
    /// the cloud base. The vortex swirl core sits on this wall; debris orbits
    /// inside it, in the band where the wind carries caught entities.
    pub(crate) fn wall_radius(&self, y: f64) -> f64 {
        let u = ((self.top_y - y) / self.span).clamp(0.0, 1.0);
        self.base_r + (self.top_r - self.base_r) * (1.0 - u)
    }

    /// Radius of the drawn dark funnel column at height fraction `u` (0 at the
    /// cloud base, 1 at the ground).
    pub(crate) fn column_radius(&self, u: f64) -> f64 {
        column_radius(self.base_r, self.top_r, self.span, u)
    }
}

/// Radius of the drawn dark funnel column at height fraction `u` (0 at the
/// cloud base, 1 at the ground): a slightly narrower foot (about 0.40 of the
/// physics base radius, was 0.50), a slim lower column, and a slightly wider
/// flare under the cloud base (about 0.74 of the base radius plus 0.40 of the
/// flare radius, was 0.78 plus 0.34), for every tornado type. The physics
/// wall ([`FunnelGeometry::wall_radius`]) is wider; the effects draw it as
/// thin haze around the column.
pub(crate) fn column_radius(base_r: f64, top_r: f64, span: f64, u: f64) -> f64 {
    let up = (1.0 - u).clamp(0.0, 1.0);
    // A forming funnel hangs only part of the way down: its flare follows
    // the span it really covers, not the full cloud-to-ground height.
    let flare_top = top_r.min(base_r + 0.5 * span.max(1.0));
    base_r * (0.40 + 0.34 * up) + flare_top * 0.40 * up.powf(2.6)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::storm::{
        Storm, STATE_FORMING, STATE_STAGE2, STATE_STAGE3, STATE_STAGE4, STATE_STAGE5,
    };

    /// A real F2 tornado, built the same way the game builds one (base radius
    /// from the stage's base size, 20 for F2).
    fn funnel_storm() -> Storm {
        let mut s = Storm::new(1, [10.0, 264.0, -5.0], 0);
        s.pos_ground = [10.0, 64.0, -5.0];
        s.level_cur_intensity_stage = STATE_STAGE2;
        s.ensure_tornado();
        s
    }

    #[test]
    fn hurricane_mesh_is_wide_at_the_bottom_and_top() {
        let mut h = Storm::new(1, [10.0, 264.0, -5.0], 0);
        h.pos_ground = [10.0, 64.0, -5.0];
        h.become_hurricane(STATE_STAGE2, STATE_STAGE5, false);
        let g = FunnelGeometry::of(&h);
        assert!((g.span() - 200.0).abs() < 1e-9);
        let foot = g.drawn_radius(1.0);
        let mid = g.drawn_radius(0.5);
        let top = g.drawn_radius(0.0);
        assert!(foot > 14.0, "hurricane foot is wide: {foot}");
        assert!(mid > foot && top > mid, "widens upward: {foot} {mid} {top}");
        assert!(top > foot * 1.5, "hurricane top is broad: {foot} {top}");
        // A hurricane of the same stage draws a much wider vortex than a
        // tornado: both its foot and its top are far wider.
        let mut t = Storm::new(2, [10.0, 264.0, -5.0], 0);
        t.pos_ground = [10.0, 64.0, -5.0];
        t.level_cur_intensity_stage = STATE_STAGE3;
        t.level_storm_intensity_max = STATE_STAGE3;
        t.ensure_tornado();
        let tg = FunnelGeometry::of(&t);
        let tg_foot = tg.drawn_radius(1.0);
        let tg_top = tg.drawn_radius(0.0);
        assert!(foot > tg_foot * 2.0, "hurricane foot {foot} vs tornado {tg_foot}");
        assert!(top > tg_top * 1.4, "hurricane top {top} vs tornado {tg_top}");
    }

    #[test]
    fn funnel_top_follows_the_cloud_deck_height_not_the_stale_storm_height() {
        let mut s = funnel_storm();
        // A storm spawned at an old cloud height still ends at the cloud deck.
        s.pos[1] = 200.0;
        let g = FunnelGeometry::of(&s);
        assert!((g.top_y() - crate::sim::settings::cloud_y()).abs() < 1e-9);
        assert!((g.top_y() - 264.0).abs() < 1e-9);
        assert!((g.span() - (264.0 - 64.0)).abs() < 1e-9);
    }

    #[test]
    fn cone_runs_from_ground_to_cloud_base_and_widens_upward() {
        let s = funnel_storm();
        let g = FunnelGeometry::of(&s);
        assert!((g.top_y() - 264.0).abs() < 1e-9);
        assert!((g.ground_y() - 64.0).abs() < 1e-9);
        assert!((g.span() - 200.0).abs() < 1e-9);
        let ground = g.wall_radius(64.0);
        let mid = g.wall_radius(164.0);
        let top = g.wall_radius(264.0);
        assert!(ground < mid && mid < top, "radius {ground} {mid} {top}");
        assert!((top - ground - 0.2 * 200.0).abs() < 1e-6);
        assert!(ground >= 2.0);
        // Outside the span the radius stays at the end values.
        assert!((g.wall_radius(0.0) - ground).abs() < 1e-9);
        assert!((g.wall_radius(400.0) - top).abs() < 1e-9);
    }

    #[test]
    fn axis_leans_downshear_from_the_ground_contact() {
        let mut s = funnel_storm();
        s.motion = [0.5, 0.0, 0.0];
        let g = FunnelGeometry::of(&s);
        let (gx, gz) = g.axis(64.0);
        assert!((gx - 10.0).abs() < 1e-9 && (gz + 5.0).abs() < 1e-9);
        let (tx, tz) = g.axis(264.0);
        let lean = (tx - gx).hypot(tz - gz);
        assert!(lean > 1.0, "cloud base must lean: {lean}");
        let (mx, mz) = g.axis(164.0);
        let mid = (mx - gx).hypot(mz - gz);
        assert!(mid > 0.0 && (mid - lean * 0.5).abs() < 1e-6);
    }

    #[test]
    fn drawn_column_is_narrow_at_the_ground_and_flares_at_the_cloud() {
        let s = funnel_storm();
        let g = FunnelGeometry::of(&s);
        let ground = g.column_radius(1.0);
        let mid = g.column_radius(0.5);
        let top = g.column_radius(0.0);
        // F2: base 20, top 60. The drawn column has a slightly narrower foot
        // (0.40 of the physics base radius, was 0.50) and a slightly wider top
        // (0.74 of the base radius plus 0.40 of the flare, was 0.78 + 0.34).
        assert!((ground - 20.0 * 0.40).abs() < 1e-6, "ground radius {ground}");
        assert!(mid > ground && mid < 20.0, "mid radius {mid}");
        assert!((top - (20.0 * 0.74 + 60.0 * 0.40)).abs() < 1e-6, "top {top}");
        assert!(top > mid * 2.0, "top flare {top} vs {mid}");
        // The soft change stays small: the foot is at most a quarter narrower
        // and the top at most a sixth wider than the old curve.
        let old_ground = 20.0 * 0.50;
        let old_top = 20.0 * 0.78 + 60.0 * 0.34;
        assert!(ground < old_ground && ground >= old_ground * 0.75, "foot {ground}");
        assert!(top > old_top && top <= old_top * 1.16, "top {top}");
        // The drawn column never wider than the physics wall.
        for step in 0..=10 {
            let u = step as f64 / 10.0;
            let y = g.top_y() - g.span() * u;
            assert!(g.column_radius(u) <= g.wall_radius(y) + 1e-9);
        }
        // A forming funnel that only hangs halfway down flares less than a
        // full funnel: the flare follows the span it covers.
        let mut forming = funnel_storm();
        forming.level_cur_intensity_stage = STATE_FORMING;
        forming.forming_strength = 0.25;
        let fg = FunnelGeometry::of(&forming);
        assert!(fg.span() < g.span());
        assert!(fg.column_radius(0.0) < g.column_radius(0.0));
    }

    #[test]
    fn forming_funnel_hangs_part_of_the_way_down() {
        let mut s = funnel_storm();
        s.level_cur_intensity_stage = STATE_FORMING;
        s.forming_strength = 0.5;
        let g = FunnelGeometry::of(&s);
        assert!((g.ground_y() - 164.0).abs() < 1e-6);
        assert!((g.span() - 100.0).abs() < 1e-6);
        // The top radius still grows with the full cloud-to-ground height.
        assert!((g.top_r() - g.base_r() - 0.2 * 200.0).abs() < 1e-6);
    }

    #[test]
    fn rope_out_narrows_radius_and_lean_together_within_a_decaying_stage() {
        // A fresh F3 funnel starts at the unroped base radius (base_size 50 / 2).
        let mut s = Storm::new(1, [0.0, 264.0, 0.0], 0);
        s.pos_ground = [0.0, 64.0, 0.0];
        s.motion = [0.5, 0.0, 0.0];
        s.level_cur_intensity_stage = STATE_STAGE3;
        s.has_storm_peaked = true;
        s.ensure_tornado();
        let lean = |g: &FunnelGeometry| {
            let (gx, _) = g.axis(64.0);
            let (tx, _) = g.axis(264.0);
            tx - gx
        };
        let g0 = FunnelGeometry::of(&s);
        let wall0 = g0.wall_radius(64.0);
        assert!((wall0 - 25.0).abs() < 1e-6, "unroped F3 base: {wall0}");
        let lean0 = lean(&g0);
        // Ten ticks only start the rope-out: the factor moves 0.004 per tick,
        // so the wall loses 25 * 0.004 * 10 = 1.0 block, not half the funnel.
        for _ in 0..10 {
            s.tick_funnel();
        }
        let g10 = FunnelGeometry::of(&s);
        let wall10 = g10.wall_radius(64.0);
        assert!(
            (wall0 - wall10 - 1.0).abs() < 1e-3,
            "gradual: {wall0} -> {wall10}"
        );
        // One decaying stage is about 1 / 0.006 = 167 ticks, and that is
        // enough for the F3 funnel to finish roping out to half its base.
        for _ in 0..160 {
            s.tick_funnel();
        }
        assert!((s.rope_live - 0.5).abs() < 1e-6, "roped factor: {}", s.rope_live);
        let g1 = FunnelGeometry::of(&s);
        let wall1 = g1.wall_radius(64.0);
        assert!((wall1 - 12.5).abs() < 1e-3, "roped F3 base: {wall1}");
        // The lean grows at the same pace: 28 blocks unroped, 56 roped.
        let lean1 = lean(&g1);
        assert!(
            (lean1 - lean0 * 2.0).abs() < 1e-6,
            "lean follows rope-out: {lean0} -> {lean1}"
        );
        // A storm that strengthens again opens back up at the same pace.
        s.has_storm_peaked = false;
        for _ in 0..10 {
            s.tick_funnel();
        }
        let wall_back = FunnelGeometry::of(&s).wall_radius(64.0);
        assert!(
            (wall_back - wall1 - 1.0).abs() < 1e-3,
            "reopens gradually: {wall1} -> {wall_back}"
        );
    }

    #[test]
    fn stage_changes_slew_the_base_radius_smoothly() {
        // A growing (unroped) F3 tornado gains a stage: the base target jumps
        // from 25 to 35 blocks, and the live radius follows at 0.25 per tick.
        let mut s = Storm::new(1, [0.0, 264.0, 0.0], 0);
        s.pos_ground = [0.0, 64.0, 0.0];
        s.level_cur_intensity_stage = STATE_STAGE3;
        s.ensure_tornado();
        assert!((FunnelGeometry::of(&s).wall_radius(64.0) - 25.0).abs() < 1e-6);
        s.stage_next();
        s.tick_funnel();
        let wall = FunnelGeometry::of(&s).wall_radius(64.0);
        assert!((wall - 25.25).abs() < 1e-6, "one tick widens by 0.25: {wall}");
        for _ in 0..39 {
            s.tick_funnel();
        }
        let wall = FunnelGeometry::of(&s).wall_radius(64.0);
        assert!(
            (wall - 35.0).abs() < 1e-6,
            "reaches the F4 base in 40 ticks: {wall}"
        );
        // A storm that drops a stage before peaking narrows just as smoothly:
        // unroped F4 back to F3, 10 blocks at 0.25 per tick.
        s.level_cur_intensity_stage = STATE_STAGE4;
        for _ in 0..60 {
            s.tick_funnel();
        }
        assert!((FunnelGeometry::of(&s).wall_radius(64.0) - 35.0).abs() < 1e-6);
        s.stage_prev();
        let mut last = 35.0;
        for _ in 0..45 {
            s.tick_funnel();
            let w = FunnelGeometry::of(&s).wall_radius(64.0);
            assert!(last - w <= 0.25 + 1e-4, "step {last} -> {w}");
            assert!(w <= last + 1e-6, "narrows only: {last} -> {w}");
            last = w;
        }
        assert!((last - 25.0).abs() < 1e-6, "F3 base reached: {last}");
    }

    #[test]
    fn mesh_crown_stays_wide_and_the_wall_only_narrows_downward() {
        let mut s = Storm::new(1, [0.0, 264.0, 0.0], 0);
        s.pos_ground = [0.0, 64.0, 0.0];
        s.level_cur_intensity_stage = STATE_STAGE2;
        s.level_storm_intensity_max = STATE_STAGE2;
        s.ensure_tornado();
        let wide = FunnelGeometry::of(&s);
        assert!(wide.crown_r() > 40.0, "wide crown: {}", wide.crown_r());
        assert!((wide.drawn_radius(0.0) - wide.crown_r()).abs() < 1e-9);
        // The drawn radius drops smoothly from the top to the foot.
        let mut last = wide.drawn_radius(0.0);
        for step in 1..=50 {
            let r = wide.drawn_radius(step as f64 / 50.0);
            assert!(r <= last + 1e-9, "radius rises at step {step}: {last} -> {r}");
            last = r;
        }
        // Roping out and dropping a stage narrow the live base and wall,
        // but the crown and the top of the mesh keep the same full width.
        s.has_storm_peaked = true;
        for _ in 0..200 {
            s.tick_funnel();
        }
        let roped = FunnelGeometry::of(&s);
        assert!(roped.base_r() < wide.base_r(), "live base narrows");
        assert!((roped.crown_r() - wide.crown_r()).abs() < 1e-9, "crown fixed");
        assert!((roped.drawn_radius(0.0) - wide.drawn_radius(0.0)).abs() < 1e-9);
        // Higher or lower terrain does not change the crown either.
        s.pos_ground = [0.0, 90.0, 0.0];
        let hill = FunnelGeometry::of(&s);
        assert!((hill.crown_r() - wide.crown_r()).abs() < 1e-9, "crown ignores terrain");
    }

    #[test]
    fn mesh_bend_is_visible_dynamic_and_anchored_at_both_ends() {
        let span = 200.0;
        let mut max_bend = 0.0f64;
        let mut max_step = 0.0f64;
        let mut last = mesh_bend(3, 1000.0, span, 0.5);
        for step in 1..=540 {
            let now = mesh_bend(3, 1000.0 + step as f64, span, 0.5);
            max_bend = max_bend.max(now.0.hypot(now.1));
            max_step = max_step.max((now.0 - last.0).hypot(now.1 - last.1));
            last = now;
        }
        assert!(max_bend > 7.0, "bend should be plainly visible: {max_bend}");
        assert!(max_bend < 22.0, "bend should stay moderate: {max_bend}");
        assert!(max_step < 0.5, "bend glides smoothly: {max_step}");
        for t in [0.0, 137.0, 1000.0] {
            for u in [0.0, 1.0] {
                let (bx, bz) = mesh_bend(3, t, span, u);
                assert!(bx.abs() < 1e-9 && bz.abs() < 1e-9, "ends stay straight");
            }
        }
    }
}
