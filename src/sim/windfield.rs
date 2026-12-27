//! Ground wind field around storms: the inflow behind a storm, the cold
//! outflow (gust front) ahead of a raining storm, the cyclonic swirl around a
//! touched-down tornado funnel, and the rule that picks the stronger of the
//! storm wind and the global wind.

use super::funnel_geom::FunnelGeometry;
use super::math::{self, V3};
use super::state::LevelState;
use super::storm::*;
use super::tornado::{cyclonic_tangent, intensity_amp, intensity_scale, rankine_profile};
use super::wind::WindManager;

/// Nearest non-firenado storm at `min_stage` or later, measured from its
/// ground position, within `max_dist` of `p`.
fn closest_ground_storm(
    state: &LevelState,
    p: V3,
    max_dist: f64,
    min_stage: i32,
) -> Option<(&Storm, f64)> {
    let mut best: Option<(&Storm, f64)> = None;
    for obj in &state.objects {
        let WeatherObj::Storm(s) = obj else {
            continue;
        };
        if s.is_dead || s.is_firenado || s.level_cur_intensity_stage < min_stage {
            continue;
        }
        let d = math::dist(p, s.pos_ground);
        if d < max_dist && best.map_or(true, |(_, bd)| d < bd) {
            best = Some((s, d));
        }
    }
    best
}

/// Radius in blocks that a storm's ground wind reaches (the original event
/// wind range).
const GROUND_WIND_RADIUS: f64 = 512.0;

/// How strong the outflow is straight ahead of a raining storm, compared to
/// the inflow at the same distance behind it.
const OUTFLOW_STRENGTH: f32 = 0.85;

/// Ground wind one storm drives at `at`, for a point `dist` blocks from the
/// storm's ground position: `(angle, factor)`.
///
/// Inflow and outflow add as vectors along the storm-to-point line. Behind
/// the storm (and all around a dry storm) the air flows in toward the storm.
/// Ahead of a moving storm that rains, rain-cooled downdraft air spreads out
/// as a gust front. The two cancel at the front boundary, so the wind calms
/// there and turns smoothly, with no jump in direction or speed.
fn ground_wind_from(storm: &Storm, at: V3, dist: f64, inflow: f32) -> (f32, f32) {
    let toward = -math::atan2_deg(storm.pos_ground[0] - at[0], storm.pos_ground[2] - at[2]);
    let machine = [storm.motion[0], storm.motion[2]];
    let motion_len = (machine[0] * machine[0] + machine[1] * machine[1]).sqrt();
    if !storm.is_precipitating() || motion_len < 1e-6 || dist < 1e-6 {
        return (toward, inflow);
    }
    let qx = at[0] - storm.pos_ground[0];
    let qz = at[2] - storm.pos_ground[2];
    let forward =
        ((qx * machine[0] + qz * machine[1]) / (dist * motion_len)).clamp(0.0, 1.0) as f32;
    // Flow along the line toward the storm: positive is inflow, negative is
    // outflow. Straight ahead (forward = 1) it is -OUTFLOW_STRENGTH * inflow.
    let net = inflow * (1.0 - (1.0 + OUTFLOW_STRENGTH) * forward);
    if net >= 0.0 {
        (toward, net)
    } else {
        ((toward + 180.0).rem_euclid(360.0), -net)
    }
}

/// Ground wind speed factor a full-strength funnel adds at its wall, on top
/// of the storm's inflow or outflow (realism addition). Ground wind is in
/// wind manager units (wind events are around 1.0 and wind readings cap at
/// 2.0); the blocks-per-tick speeds of the entity vortex in `tornado::vortex`
/// are a different scale, so this constant sets where a funnel wall
/// saturates the wind reading.
const TORNADO_GROUND_WIND: f64 = 4.0;

/// Add the cyclonic circulation of a touched-down tornado funnel to the storm
/// wind `(angle, speed)` at `at` (realism addition): a Rankine swirl around
/// the drawn funnel axis at that height (the funnel leans downshear), with
/// [`rankine_profile`] around the wall radius and [`cyclonic_tangent`] for the
/// swirl direction. Returns the angle and speed of the vector sum. Storms
/// without a funnel, pet tornadoes, funnels still forming aloft and points
/// below or above the funnel keep the plain wind.
fn add_tornado_swirl(storm: &Storm, at: V3, angle: f32, speed: f32) -> (f32, f32) {
    if storm.pet || storm.tornado.is_none() || storm.level_cur_intensity_stage < STATE_STAGE1 {
        return (angle, speed);
    }
    let geom = FunnelGeometry::of(storm);
    if at[1] > geom.top_y() || at[1] < geom.ground_y() - 8.0 {
        return (angle, speed);
    }
    let y = at[1].max(geom.ground_y());
    let (cx, cz) = geom.axis(y);
    let dx = at[0] - cx;
    let dz = at[2] - cz;
    let r = (dx * dx + dz * dz).sqrt();
    let wall = geom.wall_radius(y).max(2.0);
    let amp = intensity_amp(storm.level_cur_intensity_stage);
    let swirl = TORNADO_GROUND_WIND * intensity_scale(amp) * rankine_profile(r, wall);
    // Base wind vector plus the cyclonic tangent times the swirl speed.
    let (bx, bz) = (
        -math::sin_deg(angle) * speed as f64,
        math::cos_deg(angle) * speed as f64,
    );
    let [tx, tz] = cyclonic_tangent(dx, dz);
    let vx = bx + tx * swirl;
    let vz = bz + tz * swirl;
    let len = (vx * vx + vz * vz).sqrt();
    if len < 1.0e-6 {
        return (angle, speed);
    }
    let out_angle = math::atan2_deg(-vx, vz).rem_euclid(360.0);
    (out_angle, len as f32)
}

/// Add the cyclonic wind of a hurricane to the ground wind at `at`: a calm
/// eye, a steep rise to the strongest wind at the eyewall radius, then a
/// gradual fall to calm at the outer radius. The swirl turns along
/// [`cyclonic_tangent`] with a small inflow toward the eye, like the real
/// spiral rainbands. `speed` adds the result to the base vector `(angle,
/// speed)`. Storms that are not hurricanes keep the plain wind.
fn add_hurricane_wind(storm: &Storm, at: V3, angle: f32, speed: f32) -> (f32, f32) {
    if !storm.is_hurricane
        || storm.level_cur_intensity_stage < STATE_STAGE1
        || storm.is_spawning()
    {
        return (angle, speed);
    }
    let dx = at[0] - storm.pos_ground[0];
    let dz = at[2] - storm.pos_ground[2];
    let r = (dx * dx + dz * dz).sqrt();
    let outer = storm.hurricane_outer_radius();
    if r < 1.0e-4 || r >= outer {
        return (angle, speed);
    }
    let eye = storm.hurricane_eye_radius().max(1.0);
    let peak_r = storm.hurricane_max_wind_radius().clamp(eye + 1.0, outer - 1.0);
    let profile = if r <= eye {
        // The eye is calm; wind rises sharply at the eyewall edge.
        0.03 + 0.32 * (r / eye).powi(4)
    } else if r <= peak_r {
        let t = (r - eye) / (peak_r - eye);
        0.35 + 0.65 * t.powf(0.8)
    } else {
        let fall = (r - peak_r) / (outer - peak_r);
        (peak_r / r).powf(0.55) * (1.0 - fall * fall).max(0.0)
    };
    let swirl = storm.hurricane_wind_peak() as f64 * profile;
    let (bx, bz) = (
        -math::sin_deg(angle) * speed as f64,
        math::cos_deg(angle) * speed as f64,
    );
    let [tx, tz] = cyclonic_tangent(dx, dz);
    // Slight inflow toward the eye along the inward radial unit.
    let inward = 0.18 * swirl;
    let vx = bx + tx * swirl - dx / r * inward;
    let vz = bz + tz * swirl - dz / r * inward;
    let len = (vx * vx + vz * vz).sqrt();
    if len < 1.0e-6 {
        return (angle, speed);
    }
    let out_angle = math::atan2_deg(-vx, vz).rem_euclid(360.0);
    (out_angle, len as f32)
}

/// Ground wind of the nearest storm at high-wind stage or later within
/// [`GROUND_WIND_RADIUS`] of `at`: `(angle, factor)`. A touched-down tornado
/// adds its cyclonic swirl around the funnel wall, and a hurricane replaces
/// the inflow with its wide cyclonic circulation (calm eye, strong eyewall).
/// The wind vane, the wind streaks and the wind on loose objects all pick it
/// through [`local_ground_wind`].
fn storm_ground_wind(state: &LevelState, at: V3) -> Option<(f32, f32)> {
    let (storm, dist) = closest_ground_storm(state, at, GROUND_WIND_RADIUS, STATE_HIGHWIND)?;
    if storm.is_hurricane {
        // A hurricane has no plain storm inflow: it only blows with its
        // cyclonic field once the cloud roll-in is done and its vortex shows.
        if storm.level_cur_intensity_stage >= STATE_STAGE1 && !storm.is_spawning() {
            let (a, s) = add_hurricane_wind(storm, at, 0.0, 0.0);
            return (s > 0.01).then_some((a, s));
        }
        return None;
    }
    let inflow = WindManager::get_event_speed_factor(dist, GROUND_WIND_RADIUS);
    if inflow <= 0.0 {
        return None;
    }
    let (angle, speed) = ground_wind_from(storm, at, dist, inflow);
    Some(add_tornado_swirl(storm, at, angle, speed))
}

/// Strongest active hurricane wind at `at`: `(angle, speed)` from the
/// hurricane whose cyclonic field is fastest there. Hurricanes below hurricane
/// strength, dead storms and other storm kinds are skipped. `None` in a calm
/// eye, outside every hurricane, or when no hurricane is live.
pub(crate) fn strongest_hurricane_wind(state: &LevelState, at: V3) -> Option<(f32, f32)> {
    let mut best: Option<(f32, f32)> = None;
    for obj in &state.objects {
        let WeatherObj::Storm(s) = obj else {
            continue;
        };
        if s.is_dead
            || !s.is_hurricane
            || s.level_cur_intensity_stage < STATE_STAGE1
            || s.is_spawning()
        {
            continue;
        }
        let (angle, speed) = add_hurricane_wind(s, at, 0.0, 0.0);
        if speed < 0.2 {
            continue;
        }
        if best.map_or(true, |(_, best_speed)| speed > best_speed) {
            best = Some((angle, speed));
        }
    }
    best
}

/// Ground wind at `at` from the whole weather: `(angle, speed, from_storm)`.
/// The ground wind of the nearest strong storm is used when it beats the
/// global wind and gusts; otherwise the global wind. `from_storm` is true only
/// in the first case, so callers that draw or apply storm wind agree with the
/// wind vane.
pub(crate) fn local_ground_wind(state: &LevelState, at: V3) -> (f32, f32, bool) {
    let base = state.wind.get_wind_speed(0.0);
    match storm_ground_wind(state, at) {
        Some((angle, speed)) if speed > base => (angle, speed, true),
        _ => (state.wind.get_wind_angle(), base, false),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        add_hurricane_wind, add_tornado_swirl, ground_wind_from, local_ground_wind,
        storm_ground_wind, strongest_hurricane_wind, GROUND_WIND_RADIUS, OUTFLOW_STRENGTH,
    };
    use crate::sim::funnel_geom::FunnelGeometry;
    use crate::sim::math;
    use crate::sim::state::LevelState;
    use crate::sim::storm::{
        Storm, WeatherObj, STATE_FORMING, STATE_HIGHWIND, STATE_STAGE2, STATE_STAGE3,
        STATE_THUNDER,
    };

    /// Unit XZ direction the wind blows along for an angle in degrees.
    fn wind_dir(angle: f32) -> [f64; 2] {
        [-math::sin_deg(angle), math::cos_deg(angle)]
    }

    #[test]
    fn ground_wind_is_inflow_behind_and_outflow_ahead_of_a_raining_storm() {
        let mut s = Storm::new(1, [100.0, 264.0, 100.0], 0);
        s.pos_ground = [100.0, 64.0, 100.0];
        s.level_cur_intensity_stage = STATE_HIGHWIND;
        s.set_precipitating(true);
        // The storm moves east (+x).
        s.motion = [0.1, 0.0, 0.0];

        // West of the storm (behind it): inflow blows east toward the storm.
        let (angle, factor) = ground_wind_from(&s, [0.0, 64.0, 100.0], 100.0, 1.6);
        let dir = wind_dir(angle);
        assert!(dir[0] > 0.99 && dir[1].abs() < 0.01, "inflow: {dir:?}");
        assert!((factor - 1.6).abs() < 1e-4);

        // East of the storm (ahead of it): outflow blows east away from it.
        let (angle, factor) = ground_wind_from(&s, [200.0, 64.0, 100.0], 100.0, 1.6);
        let dir = wind_dir(angle);
        assert!(dir[0] > 0.99 && dir[1].abs() < 0.01, "outflow: {dir:?}");
        assert!((factor - 1.6 * OUTFLOW_STRENGTH).abs() < 1e-4);

        // Beside the storm the outflow has no forward speed: inflow remains.
        let (angle, factor) = ground_wind_from(&s, [100.0, 64.0, 200.0], 100.0, 1.6);
        let dir = wind_dir(angle);
        assert!(dir[1] < -0.99, "side inflow: {dir:?}");
        assert!((factor - 1.6).abs() < 1e-4);

        // A dry storm draws air in from every side: west toward the storm.
        s.set_precipitating(false);
        let (angle, _) = ground_wind_from(&s, [200.0, 64.0, 100.0], 100.0, 1.6);
        assert!(wind_dir(angle)[0] < -0.99);
    }

    #[test]
    fn gust_front_calms_and_turns_smoothly() {
        let mut s = Storm::new(1, [100.0, 264.0, 100.0], 0);
        s.pos_ground = [100.0, 64.0, 100.0];
        s.level_cur_intensity_stage = STATE_HIGHWIND;
        s.set_precipitating(true);
        s.motion = [0.1, 0.0, 0.0];
        // On the front boundary, where inflow and outflow cancel, the air is calm.
        let theta = (1.0 / (1.0 + OUTFLOW_STRENGTH as f64)).acos();
        let at = [
            100.0 + 100.0 * theta.cos(),
            64.0,
            100.0 + 100.0 * theta.sin(),
        ];
        let (_, factor) = ground_wind_from(&s, at, 100.0, 1.6);
        assert!(factor < 0.01, "front boundary is not calm: {factor}");
        // The wind vector moves smoothly across the front from inflow to
        // outflow: no jump in speed or direction.
        let mut prev: Option<[f64; 2]> = None;
        for step in 0..=40 {
            let a = (40.0 + step as f64 * 0.75).to_radians();
            let at = [100.0 + 100.0 * a.cos(), 64.0, 100.0 + 100.0 * a.sin()];
            let (angle, factor) = ground_wind_from(&s, at, 100.0, 1.6);
            let dir = wind_dir(angle);
            let v = [dir[0] * factor as f64, dir[1] * factor as f64];
            if let Some(p) = prev {
                let jump = (v[0] - p[0]).hypot(v[1] - p[1]);
                assert!(jump < 0.2, "wind jumps by {jump} at step {step}");
            }
            prev = Some(v);
        }
    }

    #[test]
    fn storm_wind_is_used_only_when_it_beats_the_global_wind() {
        let mut state = LevelState::default();
        state.wind.wind_time_event = 0;
        state.wind.wind_time_gust = 0;
        state.wind.wind_angle_global = 0.0;
        state.wind.wind_speed_global = 0.5;
        let mut s = Storm::new(1, [100.0, 264.0, 100.0], 0);
        s.pos_ground = [100.0, 64.0, 100.0];
        s.level_cur_intensity_stage = STATE_HIGHWIND;
        state.objects.push(WeatherObj::Storm(Box::new(s)));
        // 100 blocks away the storm inflow is 1.61, stronger than 0.5.
        let (angle, speed, from_storm) = local_ground_wind(&state, [0.0, 64.0, 100.0]);
        assert!(from_storm);
        let expected = 2.0 * (1.0 - 100.0 / GROUND_WIND_RADIUS) as f32;
        assert!((speed - expected).abs() < 1e-4);
        assert!(wind_dir(angle)[0] > 0.99);
        // 450 blocks away the storm wind is 0.24, weaker than 0.5: the global
        // wind (angle 0, blowing toward +z) is used.
        let (angle, speed, from_storm) = local_ground_wind(&state, [550.0, 64.0, 100.0]);
        assert!(!from_storm);
        assert!((speed - 0.5).abs() < 1e-6);
        assert!(wind_dir(angle)[1] > 0.99);
        // A gale stronger than the storm wind wins even close to the storm.
        state.wind.wind_speed_global = 1.8;
        let (angle, speed, from_storm) = local_ground_wind(&state, [0.0, 64.0, 100.0]);
        assert!(!from_storm);
        assert!((speed - 1.8).abs() < 1e-6);
        assert!(wind_dir(angle)[1] > 0.99);
    }

    #[test]
    fn storm_ground_wind_fades_with_distance() {
        let mut state = LevelState::default();
        let mut s = Storm::new(1, [100.0, 264.0, 100.0], 0);
        s.pos_ground = [100.0, 64.0, 100.0];
        s.level_cur_intensity_stage = STATE_HIGHWIND;
        state.objects.push(WeatherObj::Storm(Box::new(s)));
        // A dry storm: inflow from the west side, fading to zero at the rim.
        let (angle, factor) = storm_ground_wind(&state, [0.0, 64.0, 100.0]).expect("storm wind");
        let expected = 2.0 * (1.0 - 100.0 / GROUND_WIND_RADIUS) as f32;
        assert!((factor - expected).abs() < 1e-4);
        assert!(wind_dir(angle)[0] > 0.99);
        assert!(storm_ground_wind(&state, [700.0, 64.0, 100.0]).is_none());
        // Below the high-wind stage there is no storm wind.
        let mut weak = Storm::new(2, [100.0, 264.0, 100.0], 0);
        weak.pos_ground = [100.0, 64.0, 100.0];
        weak.level_cur_intensity_stage = STATE_THUNDER;
        let mut calm = LevelState::default();
        calm.objects.push(WeatherObj::Storm(Box::new(weak)));
        assert!(storm_ground_wind(&calm, [0.0, 64.0, 100.0]).is_none());
    }

    #[test]
    fn tornado_ground_wind_turns_cyclonically_around_the_funnel() {
        let mut s = Storm::new(1, [100.0, 264.0, 100.0], 0);
        s.pos_ground = [100.0, 64.0, 100.0];
        s.pos_base_formation = [100.0, 64.0, 100.0];
        s.level_cur_intensity_stage = STATE_STAGE2;
        s.level_cur_stages_intensity = 1.0;
        s.set_precipitating(false);
        // A storm without a funnel leaves the storm wind alone.
        let base = add_tornado_swirl(&s, [120.0, 64.0, 100.0], 90.0, 1.6);
        assert_eq!(base, (90.0, 1.6));
        s.ensure_tornado();
        let geom = FunnelGeometry::of(&s);
        let wall = geom.wall_radius(64.0).max(2.0);
        // Dry storm: at the east wall the inflow blows west (angle 90).
        let east = [100.0 + wall, 64.0, 100.0];
        let (angle, speed) = add_tornado_swirl(&s, east, 90.0, 1.9);
        let dir = wind_dir(angle);
        // Inward (west, -x) plus cyclonic north (-z) at the east point.
        assert!(dir[0] < -0.4 && dir[1] < -0.4, "east of the funnel: {dir:?}");
        assert!(speed > 1.9, "faster at the wall: {speed}");
        // At the west wall the inflow blows east (angle 270) and the swirl
        // turns south (+z).
        let west = [100.0 - wall, 64.0, 100.0];
        let (angle, _) = add_tornado_swirl(&s, west, 270.0, 1.9);
        let dir = wind_dir(angle);
        assert!(dir[0] > 0.4 && dir[1] > 0.4, "west of the funnel: {dir:?}");
        // The swirl fades with distance: far out the storm wind holds (less
        // than 10 degrees of turn 400 blocks from the axis).
        let (angle, _) = add_tornado_swirl(&s, [500.0, 64.0, 100.0], 90.0, 1.0);
        assert!(wind_dir(angle)[0] < -0.98, "far turn: {angle}");
        // When the storm wind cancels to zero (the gust front boundary), the
        // funnel swirl alone drives streaks and the vane: pure north here.
        let (a, sp) = add_tornado_swirl(&s, east, 90.0, 0.0);
        let d = wind_dir(a);
        assert!(sp > 0.0 && d[0].abs() < 0.01 && d[1] < -0.99, "pure swirl: {d:?} {sp}");
        // A forming funnel still aloft has not touched down: no swirl.
        let mut forming = s.clone();
        forming.level_cur_intensity_stage = STATE_FORMING;
        assert_eq!(add_tornado_swirl(&forming, east, 90.0, 1.6), (90.0, 1.6));
        // High in a leaning funnel the swirl circles the leaning axis: the
        // point east of the leaning wall turns more than the point east of
        // the storm column at the same height (inside the wall cone).
        let mut moving = s.clone();
        moving.motion = [0.1, 0.0, 0.0];
        let mgeom = FunnelGeometry::of(&moving);
        let (ax, az) = mgeom.axis(200.0);
        assert!(ax > 100.0 + 10.0, "funnel leans downshear: {ax}");
        let mwall = mgeom.wall_radius(200.0);
        let base_dir = wind_dir(90.0);
        let turn = |at: [f64; 3]| -> f64 {
            let (a, _) = add_tornado_swirl(&moving, at, 90.0, 1.0);
            let d = wind_dir(a);
            base_dir[0] * d[0] + base_dir[1] * d[1]
        };
        let at_wall = turn([ax + mwall, 200.0, az]);
        let at_storm = turn([100.0 + mwall, 200.0, 100.0]);
        assert!(
            at_wall < at_storm,
            "swirl follows the leaning axis: {at_wall} vs {at_storm}"
        );
        // Above the cloud base and for pet tornadoes there is no swirl.
        let above = [120.0, 300.0, 100.0];
        assert_eq!(add_tornado_swirl(&s, above, 90.0, 1.6), (90.0, 1.6));
        // The wind vane and streaks read the swirled wind through the field.
        let mut state = LevelState::default();
        state.wind.wind_speed_global = 0.0;
        state.wind.wind_time_gust = 0;
        state.wind.wind_time_event = 0;
        state.objects.push(WeatherObj::Storm(Box::new(s.clone())));
        let (la, ls, from_storm) = local_ground_wind(&state, east);
        let d = wind_dir(la);
        assert!(from_storm && ls > 1.0, "storm wind: {ls}");
        assert!(d[0] < -0.4 && d[1] < -0.4, "vane and streaks turn: {d:?}");
        s.pet = true;
        assert_eq!(add_tornado_swirl(&s, east, 90.0, 1.6), (90.0, 1.6));
    }

    #[test]
    fn hurricane_wind_is_strong_cyclonic_wind_with_a_calm_eye() {
        let mut state = LevelState::default();
        state.wind.wind_speed_global = 0.0;
        state.wind.wind_time_gust = 0;
        state.wind.wind_time_event = 0;
        let mut h = Storm::new(1, [100.0, 264.0, 100.0], 0);
        h.pos_ground = [100.0, 64.0, 100.0];
        h.become_hurricane(STATE_STAGE3, STATE_STAGE3, true);
        let eye = h.hurricane_eye_radius();
        let peak_r = h.hurricane_max_wind_radius();
        let outer = h.hurricane_outer_radius();
        assert!(peak_r > eye && outer > peak_r);
        state.objects.push(WeatherObj::Storm(Box::new(h)));
        // The eye is calm: no storm wind beats the calm global air.
        let (_, eye_speed, _) = local_ground_wind(&state, [100.0, 64.0, 100.0]);
        assert!(eye_speed < 0.25, "eye should be calm: {eye_speed}");
        // At the east eyewall the wind is very strong, blowing north (the
        // cyclonic tangent) and slightly inward toward the eye.
        let east = [100.0 + peak_r, 64.0, 100.0];
        let (angle, speed, from_storm) = local_ground_wind(&state, east);
        assert!(from_storm, "hurricane wind beats calm air");
        assert!(speed > 2.5, "crazy eyewall wind: {speed}");
        let dir = wind_dir(angle);
        assert!(dir[0] < -0.1 && dir[1] < -0.8, "east eyewall: {dir:?}");
        // North of the eye the same swirl blows west and slightly inward.
        let north = [100.0, 64.0, 100.0 - peak_r];
        let (angle, speed, from_storm) = local_ground_wind(&state, north);
        assert!(from_storm && speed > 2.5);
        let dir = wind_dir(angle);
        assert!(dir[0] < -0.8 && dir[1] > 0.1, "north eyewall: {dir:?}");
        // Outside the outer radius the hurricane field is gone.
        let far = [100.0 + outer + 5.0, 64.0, 100.0];
        let (_, speed, from_storm) = local_ground_wind(&state, far);
        assert!(!from_storm && speed == 0.0);
        // Pure swirl helper: zero base wind stays zero at the center.
        let WeatherObj::Storm(h) = &state.objects[0] else {
            panic!("expected storm");
        };
        assert_eq!(
            add_hurricane_wind(h, [100.0, 64.0, 100.0], 45.0, 0.0),
            (45.0, 0.0)
        );
    }

    #[test]
    fn strongest_hurricane_wind_skips_calm_eyes_and_other_storms() {
        let mut calm = LevelState::default();
        let eye = [100.0, 64.0, 100.0];
        assert!(strongest_hurricane_wind(&calm, eye).is_none());
        let mut h = Storm::new(1, [100.0, 264.0, 100.0], 0);
        h.pos_ground = [100.0, 64.0, 100.0];
        h.become_hurricane(STATE_STAGE3, STATE_STAGE3, true);
        let peak = h.hurricane_max_wind_radius();
        let outer = h.hurricane_outer_radius();
        calm.objects.push(WeatherObj::Storm(Box::new(h.clone())));
        let (_, speed) = strongest_hurricane_wind(&calm, [100.0 + peak, 64.0, 100.0])
            .expect("eyewall wind");
        assert!(speed > 2.5, "strong eyewall wind: {speed}");
        // Eye and outside the outer radius are calm.
        assert!(strongest_hurricane_wind(&calm, eye).is_none());
        assert!(strongest_hurricane_wind(&calm, [100.0 + outer + 5.0, 64.0, 100.0]).is_none());
        // A plain storm is not a hurricane.
        let mut state = LevelState::default();
        let mut plain = Storm::new(2, [100.0, 264.0, 100.0], 0);
        plain.pos_ground = [100.0, 64.0, 100.0];
        plain.level_cur_intensity_stage = STATE_HIGHWIND;
        state.objects.push(WeatherObj::Storm(Box::new(plain)));
        assert!(strongest_hurricane_wind(&state, [100.0 + peak, 64.0, 100.0]).is_none());
    }

    #[test]
    fn hurricane_wind_waits_for_the_cloud_roll_in() {
        let mut h = Storm::new(1, [100.0, 264.0, 100.0], 0);
        h.pos_ground = [100.0, 64.0, 100.0];
        h.become_hurricane(STATE_STAGE3, STATE_STAGE3, true);
        let peak = h.hurricane_max_wind_radius();
        let at = [100.0 + peak, 64.0, 100.0];
        h.start_spawn_sequence();
        let mut state = LevelState::default();
        state.objects.push(WeatherObj::Storm(Box::new(h.clone())));
        assert!(
            strongest_hurricane_wind(&state, at).is_none(),
            "no hurricane wind while the clouds roll in"
        );
        assert_eq!(
            add_hurricane_wind(&h, at, 45.0, 0.0),
            (45.0, 0.0),
            "the plain wind is unchanged during the roll-in"
        );
        assert!(
            storm_ground_wind(&state, at).is_none(),
            "no local storm wind before the vortex appears"
        );
        h.spawn_warmup = 0;
        state.objects = vec![WeatherObj::Storm(Box::new(h))];
        assert!(
            strongest_hurricane_wind(&state, at).is_some(),
            "hurricane wind starts once the vortex shows"
        );
        assert!(storm_ground_wind(&state, at).is_some());
    }
}
