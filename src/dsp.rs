//! Filters and envelope followers, all running at 48 kHz.

use std::f64::consts::PI;

pub const RATE: usize = 48_000;

#[derive(Clone, Copy)]
pub struct Biquad {
    b: [f32; 3],
    a: [f32; 2],
    z: [f32; 2],
}

impl Biquad {
    fn new(hz: f64, q: f64, b: impl Fn(f64) -> [f64; 3]) -> Self {
        let w = 2.0 * PI * hz / RATE as f64;
        let (c, alpha) = (w.cos(), w.sin() / (2.0 * q));
        let a0 = 1.0 + alpha;
        Self { b: b(c).map(|v| (v / a0) as f32), a: [(-2.0 * c / a0) as f32, ((1.0 - alpha) / a0) as f32], z: [0.0; 2] }
    }

    pub fn low_pass(hz: f64, q: f64) -> Self {
        Self::new(hz, q, |c| [(1.0 - c) / 2.0, 1.0 - c, (1.0 - c) / 2.0])
    }

    pub fn high_pass(hz: f64, q: f64) -> Self {
        Self::new(hz, q, |c| [(1.0 + c) / 2.0, -(1.0 + c), (1.0 + c) / 2.0])
    }

    pub fn run(&mut self, x: f32) -> f32 {
        let y = self.b[0] * x + self.z[0];
        self.z[0] = self.b[1] * x - self.a[0] * y + self.z[1];
        self.z[1] = self.b[2] * x - self.a[1] * y;
        y
    }

    /// Denormals make the CPU crawl once the input goes silent.
    pub fn flush(&mut self) {
        for z in &mut self.z {
            if z.abs() < 1e-15 {
                *z = 0.0;
            }
        }
    }
}

/// Fourth-order band-pass.
#[derive(Clone, Copy)]
pub struct Band([Biquad; 4]);

impl Band {
    pub fn new(low_hz: f64, high_hz: f64) -> Self {
        Self([
            Biquad::high_pass(low_hz, 0.5412),
            Biquad::high_pass(low_hz, 1.3066),
            Biquad::low_pass(high_hz, 0.5412),
            Biquad::low_pass(high_hz, 1.3066),
        ])
    }

    pub fn run(&mut self, x: f32) -> f32 {
        self.0.iter_mut().fold(x, |x, f| f.run(x))
    }

    pub fn flush(&mut self) {
        self.0.iter_mut().for_each(Biquad::flush);
    }
}

/// Follows a level, with separate speeds for going up and coming down.
#[derive(Clone, Copy)]
pub struct Follower {
    attack: f32,
    release: f32,
    pub value: f32,
}

impl Follower {
    pub fn new(attack_ms: f64, release_ms: f64) -> Self {
        let coef = |ms: f64| (1.0 - (-1000.0 / (ms * RATE as f64)).exp()) as f32;
        Self { attack: coef(attack_ms), release: coef(release_ms), value: 0.0 }
    }

    pub fn starting_at(self, value: f32) -> Self {
        Self { value, ..self }
    }

    pub fn run(&mut self, level: f32) -> f32 {
        self.value += (level - self.value) * if level > self.value { self.attack } else { self.release };
        if self.value < 1e-9 {
            self.value = 0.0;
        }
        self.value
    }
}
