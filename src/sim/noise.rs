//! Port of Minecraft's `PerlinNoise` / `ImprovedNoise` used by Weather2's
//! optional perlin wind (`ConfigWind.Wind_UsePerlinNoise`).

use super::rng::Rng;

#[derive(Clone, Debug)]
struct ImprovedNoise {
    p: [u8; 512],
}

impl ImprovedNoise {
    fn new(rng: &mut Rng) -> Self {
        let mut perm: [u8; 256] = [0; 256];
        for (i, slot) in perm.iter_mut().enumerate() {
            *slot = i as u8;
        }
        for i in (1..256).rev() {
            let j = rng.next_int(i as i32 + 1) as usize;
            perm.swap(i, j);
        }
        let mut p = [0u8; 512];
        for i in 0..512 {
            p[i] = perm[i & 255];
        }
        Self { p }
    }

    fn grad(hash: u8, x: f64, y: f64, z: f64) -> f64 {
        let i = hash as i32 & 15;
        let d = if i < 8 { x } else { y };
        let e = if i < 4 {
            y
        } else if i == 12 || i == 14 {
            x
        } else {
            z
        };
        (if i & 1 == 0 { d } else { -d }) + (if i & 2 == 0 { e } else { -e })
    }

    fn fade(t: f64) -> f64 {
        t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
    }

    fn lerp(t: f64, a: f64, b: f64) -> f64 {
        a + t * (b - a)
    }

    fn noise(&self, x: f64, y: f64, z: f64) -> f64 {
        let xf = x.floor();
        let yf = y.floor();
        let zf = z.floor();
        let xb = (xf as i32 & 255) as usize;
        let yb = (yf as i32 & 255) as usize;
        let zb = (zf as i32 & 255) as usize;
        let xr = x - xf;
        let yr = y - yf;
        let zr = z - zf;
        let u = Self::fade(xr);
        let v = Self::fade(yr);
        let w = Self::fade(zr);
        let p = &self.p;
        let a = p[xb] as usize + yb;
        let aa = p[a] as usize + zb;
        let ab = p[a + 1] as usize + zb;
        let b = p[xb + 1] as usize + yb;
        let ba = p[b] as usize + zb;
        let bb = p[b + 1] as usize + zb;
        Self::lerp(
            w,
            Self::lerp(
                v,
                Self::lerp(
                    u,
                    Self::grad(p[aa], xr, yr, zr),
                    Self::grad(p[ba], xr - 1.0, yr, zr),
                ),
                Self::lerp(
                    u,
                    Self::grad(p[ab], xr, yr - 1.0, zr),
                    Self::grad(p[bb], xr - 1.0, yr - 1.0, zr),
                ),
            ),
            Self::lerp(
                v,
                Self::lerp(
                    u,
                    Self::grad(p[aa + 1], xr, yr, zr - 1.0),
                    Self::grad(p[ba + 1], xr - 1.0, yr, zr - 1.0),
                ),
                Self::lerp(
                    u,
                    Self::grad(p[ab + 1], xr, yr - 1.0, zr - 1.0),
                    Self::grad(p[bb + 1], xr - 1.0, yr - 1.0, zr - 1.0),
                ),
            ),
        )
    }
}

#[derive(Clone, Debug)]
pub struct PerlinNoise {
    octaves: Vec<ImprovedNoise>,
    amplitudes: Vec<f64>,
}

impl PerlinNoise {
    /// `first_octave` and `amplitudes` follow Weather2's `PerlinNoiseHelper`
    /// (`new PerlinNoise(world.random, firstOctave, amplitudes)`).
    pub fn new(seed: u64, first_octave: i32, amplitudes: &[f64]) -> Self {
        let mut rng = Rng::new(seed);
        let octaves = amplitudes
            .iter()
            .map(|_| ImprovedNoise::new(&mut rng))
            .collect();
        let _ = first_octave;
        Self {
            octaves,
            amplitudes: amplitudes.to_vec(),
        }
    }

    pub fn get_value(&self, x: f64, y: f64, z: f64) -> f64 {
        let mut total = 0.0;
        let mut freq = 1.0;
        for (noise, amp) in self.octaves.iter().zip(self.amplitudes.iter()) {
            total += amp * noise.noise(x * freq, y * freq, z * freq);
            freq *= 2.0;
        }
        total
    }
}
