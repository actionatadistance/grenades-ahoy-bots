//! Deterministic seeded RNG (mulberry32) — no `rand` dependency so headless
//! sims with the same seed replay identically.

pub struct Rng {
    pub state: u32,
}

impl Rng {
    pub fn new(seed: u32) -> Self {
        Self { state: seed.max(1) }
    }

    pub fn next_f32(&mut self) -> f32 {
        self.state = self.state.wrapping_add(0x6D2B79F5);
        let mut t = self.state;
        t = (t ^ (t >> 15)).wrapping_mul(t | 1);
        t ^= t.wrapping_add((t ^ (t >> 7)).wrapping_mul(t | 61));
        ((t ^ (t >> 14)) as f64 / 4294967296.0) as f32
    }

    pub fn range(&mut self, a: f32, b: f32) -> f32 {
        a + (b - a) * self.next_f32()
    }

    /// Inclusive on both ends.
    pub fn int(&mut self, a: i32, b: i32) -> i32 {
        a + (self.next_f32() * (b - a + 1) as f32) as i32
    }

    pub fn chance(&mut self, p: f32) -> bool {
        self.next_f32() < p
    }

    pub fn pick<'a, T>(&mut self, v: &'a [T]) -> &'a T {
        &v[(self.next_f32() * v.len() as f32) as usize % v.len()]
    }
}

pub fn hash2(seed: u32, x: i32, y: i32) -> f32 {
    let mut h = seed
        ^ (x as u32).wrapping_mul(374761393)
        ^ (y as u32).wrapping_mul(668265263);
    h = (h ^ (h >> 13)).wrapping_mul(1274126177);
    (h ^ (h >> 16)) as f32 / 4294967296.0
}

pub fn value_noise2(seed: u32, x: f32, y: f32) -> f32 {
    let xi = x.floor();
    let yi = y.floor();
    let fx = x - xi;
    let fy = y - yi;
    let sx = fx * fx * (3.0 - 2.0 * fx);
    let sy = fy * fy * (3.0 - 2.0 * fy);
    let (xi, yi) = (xi as i32, yi as i32);
    let a = hash2(seed, xi, yi);
    let b = hash2(seed, xi + 1, yi);
    let c = hash2(seed, xi, yi + 1);
    let d = hash2(seed, xi + 1, yi + 1);
    a + (b - a) * sx + (c - a) * sy + (a - b - c + d) * sx * sy
}

/// Fractal noise in [0, 1].
pub fn fbm(seed: u32, mut x: f32, mut y: f32, octaves: u32) -> f32 {
    let mut amp = 1.0;
    let mut sum = 0.0;
    let mut total = 0.0;
    for o in 0..octaves {
        sum += value_noise2(seed.wrapping_add(o * 101), x, y) * amp;
        total += amp;
        x *= 2.0;
        y *= 2.0;
        amp *= 0.5;
    }
    sum / total
}
