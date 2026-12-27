//! Small vector and angle helpers matching the math Weather2 uses on `Vec3`.

pub type V3 = [f64; 3];

pub const ZERO: V3 = [0.0, 0.0, 0.0];

pub fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

pub fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

pub fn scale(a: V3, s: f64) -> V3 {
    [a[0] * s, a[1] * s, a[2] * s]
}

pub fn length(a: V3) -> f64 {
    (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt()
}

pub fn dist(a: V3, b: V3) -> f64 {
    length(sub(a, b))
}

pub fn dist_xz(a: V3, b: V3) -> f64 {
    let dx = a[0] - b[0];
    let dz = a[2] - b[2];
    (dx * dx + dz * dz).sqrt()
}

pub fn normalize(a: V3) -> V3 {
    let len = length(a);
    if len < 1.0e-4 {
        [0.0, 0.0, 0.0]
    } else {
        scale(a, 1.0 / len)
    }
}

pub fn atan2_deg(z: f64, x: f64) -> f32 {
    (z.atan2(x) * 180.0 / std::f64::consts::PI) as f32
}

pub fn sin_deg(deg: f32) -> f64 {
    (deg as f64).to_radians().sin()
}

pub fn cos_deg(deg: f32) -> f64 {
    (deg as f64).to_radians().cos()
}

/// `Mth.wrapDegrees`: wrap an angle into -180..180. `rem_euclid` keeps the
/// result exact for any finite angle: a huge saved wind angle must not spin
/// a loop. A non-finite angle reads 0.
pub fn wrap_degrees(angle: f32) -> f32 {
    if !angle.is_finite() {
        return 0.0;
    }
    let wrapped = angle.rem_euclid(360.0);
    if wrapped >= 180.0 {
        wrapped - 360.0
    } else {
        wrapped
    }
}

pub fn floor_i(v: f64) -> i32 {
    v.floor() as i32
}

#[cfg(test)]
mod tests {
    use super::wrap_degrees;

    #[test]
    fn wrap_degrees_matches_mth_for_normal_and_extreme_angles() {
        assert_eq!(wrap_degrees(0.0), 0.0);
        assert_eq!(wrap_degrees(170.0), 170.0);
        assert_eq!(wrap_degrees(-170.0), -170.0);
        assert_eq!(wrap_degrees(180.0), -180.0);
        assert_eq!(wrap_degrees(-180.0), -180.0);
        assert_eq!(wrap_degrees(190.0), -170.0);
        assert_eq!(wrap_degrees(-190.0), 170.0);
        assert_eq!(wrap_degrees(540.0), -180.0);
        assert_eq!(wrap_degrees(725.0), 5.0);
        // Huge finite saved angles resolve at once, never in a loop step.
        for angle in [1.0e30f32, -1.0e30, 1.0e38, -1.0e38] {
            let wrapped = wrap_degrees(angle);
            assert!((-180.0..180.0).contains(&wrapped), "{angle} -> {wrapped}");
        }
        // A non-finite angle reads 0 instead of poisoning the wind.
        assert_eq!(wrap_degrees(f32::NAN), 0.0);
        assert_eq!(wrap_degrees(f32::INFINITY), 0.0);
    }
}
