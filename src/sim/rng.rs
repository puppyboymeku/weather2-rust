//! Deterministic pseudo random generator used by the simulation.
//!
//! Weather2 uses `java.util.Random`; this generator has the same shape of
//! operations (`nextInt(bound)`, `nextFloat`, `nextDouble`, `nextBoolean`) so
//! the ported formulas read the same, seeded per level from the world seed.

#[derive(Clone, Debug)]
pub struct Rng {
    state: u64,
}

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self {
            state: seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1,
        }
    }

    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.state = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    pub fn next_u32(&mut self) -> u32 {
        (self.next_u64() >> 32) as u32
    }

    /// `Random.nextInt(bound)`: uniform in `0..bound`; 0 for a non-positive bound.
    pub fn next_int(&mut self, bound: i32) -> i32 {
        if bound <= 0 {
            return 0;
        }
        (self.next_u32() % bound as u32) as i32
    }

    pub fn next_range(&mut self, min: i32, max: i32) -> i32 {
        if max <= min {
            return min;
        }
        min + self.next_int(max - min)
    }

    pub fn next_f32(&mut self) -> f32 {
        (self.next_u32() >> 8) as f32 / (1u32 << 24) as f32
    }

    pub fn next_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }

    pub fn next_bool(&mut self) -> bool {
        self.next_u32() & 1 != 0
    }

    /// `(nextFloat() - nextFloat())`, the symmetric noise Weather2 uses.
    pub fn signed_f32(&mut self) -> f32 {
        self.next_f32() - self.next_f32()
    }
}
