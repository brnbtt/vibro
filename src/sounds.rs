//! Made-up game sounds and instruments for the "try it" buttons and the tests. They go through the real engine.

use std::f32::consts::TAU;

use crate::dsp::{Biquad, RATE};

const Q: f64 = std::f64::consts::FRAC_1_SQRT_2;

/// White noise from a small seeded generator, so every run sounds the same.
pub struct Noise(u32);

impl Noise {
    pub fn new(seed: u32) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9) | 1)
    }

    /// 0 to 1.
    fn unit(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        (self.0 >> 8) as f32 / (1u32 << 24) as f32
    }

    /// -1 to 1.
    pub fn next(&mut self) -> f32 {
        self.unit() * 2.0 - 1.0
    }
}

/// One of the "try it" sounds, in button order.
pub fn by_index(i: usize) -> Option<Vec<f32>> {
    match i {
        0 => Some(slam(0.6, 0.6)),
        1 => Some(thunder()),
        2 => Some(crackle()),
        3 => Some(left_to_right()),
        _ => None,
    }
}

/// One of the "try it" sounds of music mode, in button order.
pub fn music_by_index(i: usize) -> Option<Vec<f32>> {
    match i {
        0 => Some(kick()),
        1 => Some(snare()),
        2 => Some([hat(), hat(), hat(), hat()].concat()),
        3 => Some([55.0, 65.4, 82.4, 41.2].map(|hz| bass_note(hz, 0.45)).concat()),
        4 => Some(voice()),
        5 => Some(drop()),
        _ => None,
    }
}

fn render(seconds: f32, mut sample: impl FnMut(f32) -> [f32; 2]) -> Vec<f32> {
    (0..(seconds * RATE as f32) as usize).flat_map(|i| sample(i as f32 / RATE as f32)).collect()
}

/// A heavy hit: a burst of low noise over a deep, slower tone.
pub fn slam(left: f32, right: f32) -> Vec<f32> {
    let (mut noise, mut low) = (Noise::new(7), Biquad::low_pass(260.0, Q));
    render(0.7, |t| {
        if t < 0.02 {
            return [0.0; 2];
        }
        let t0 = t - 0.02;
        let v = low.run(noise.next()) * 2.2 * (-t0 / 0.06).exp() + (TAU * 48.0 * t).sin() * (-t0 / 0.16).exp();
        [v * left, v * right]
    })
}

/// A bright crack, then a long uneven roll.
pub fn thunder() -> Vec<f32> {
    let (mut noise, mut low, mut swell) = (Noise::new(7), Biquad::low_pass(140.0, Q), 0.4f32);
    render(2.4, |t| {
        let n = noise.next();
        swell = (swell + noise.next() * 0.002).clamp(0.15, 1.0);
        let crack = if t < 0.02 { 0.0 } else { (-(t - 0.02) / 0.035).exp() };
        let roll = if t < 0.05 { 0.0 } else { (-(t - 0.05) / 0.7).exp() * swell };
        [n * 0.55 * crack + low.run(n) * 4.0 * roll; 2]
    })
}

/// Random sharp little pops, like fire or snapping vines.
pub fn crackle() -> Vec<f32> {
    let (mut noise, mut env) = (Noise::new(7), 0.0f32);
    render(1.6, |_| {
        if noise.unit() < 22.0 / RATE as f32 {
            env = 0.3 + 0.7 * noise.unit();
        }
        env *= 0.9965;
        [noise.next() * env * 0.6; 2]
    })
}

pub fn left_to_right() -> Vec<f32> {
    let part = (0.4 * RATE as f32) as usize * 2;
    [(0.6, 0.0), (0.6, 0.2), (0.2, 0.6), (0.0, 0.6)]
        .into_iter()
        .flat_map(|(l, r)| slam(l, r).into_iter().take(part).collect::<Vec<_>>())
        .collect()
}

/// A click and a deep tone that falls fast.
pub fn kick() -> Vec<f32> {
    let (mut noise, mut phase) = (Noise::new(7), 0.0f32);
    render(0.35, |t| {
        phase += (48.0 + 130.0 * (-t / 0.025).exp()) / RATE as f32;
        let click = noise.next() * (-t / 0.002).exp() * 0.25;
        [((TAU * phase).sin() * (-t / 0.11).exp() + click) * 0.7; 2]
    })
}

/// A burst of noise over a short tone.
pub fn snare() -> Vec<f32> {
    let mut noise = Noise::new(8);
    render(0.3, |t| {
        [((TAU * 190.0 * t).sin() * (-t / 0.05).exp() * 0.35 + noise.next() * (-t / 0.07).exp() * 0.5) * 0.7; 2]
    })
}

/// Very bright noise.
pub fn hat() -> Vec<f32> {
    let (mut noise, mut high) = (Noise::new(9), [Biquad::high_pass(7500.0, Q); 2]);
    render(0.15, |t| {
        let v = high.iter_mut().fold(noise.next(), |x, f| f.run(x));
        [v * (-t / 0.025).exp() * 0.3; 2]
    })
}

pub fn bass_note(hz: f32, seconds: f32) -> Vec<f32> {
    render(seconds, |t| {
        let edge = (t / 0.015).min((seconds - t) / 0.03).clamp(0.0, 1.0);
        let wave = |n: f32| (TAU * hz * n * t).sin() / (n * n);
        [(wave(1.0) + wave(2.0) + wave(3.0)) * edge * 0.25; 2]
    })
}

#[cfg(test)]
pub fn chord(seconds: f32) -> Vec<f32> {
    render(seconds, |t| {
        let edge = (t / 0.08).min((seconds - t) / 0.08).clamp(0.0, 1.0);
        let sum: f32 = [440.0, 554.4, 659.3].iter().map(|hz| (TAU * hz * t).sin()).sum();
        [sum * edge * 0.03; 2]
    })
}

/// Something like a sung "ah", sliding from one note to another.
pub fn voice() -> Vec<f32> {
    let mut phase = 0.0f32;
    render(1.6, |t| {
        let slide = ((t - 0.7) / 0.15).clamp(0.0, 1.0);
        phase += (330.0 + 110.0 * slide + 5.0 * (TAU * 5.5 * t).sin()) / RATE as f32;
        let edge = (t / 0.06).min((1.6 - t) / 0.2).clamp(0.0, 1.0);
        let wave: f32 = [(1.0, 0.6), (2.0, 1.0), (3.0, 0.7), (4.0, 0.3), (7.0, 0.15)]
            .iter()
            .map(|(n, amp)| (TAU * phase * n).sin() * amp)
            .sum();
        [wave * edge * 0.12; 2]
    })
}

/// A beat, a build-up without bass, and the bass coming back six seconds in.
pub fn drop() -> Vec<f32> {
    let mut noise = Noise::new(10);
    let mut high = Biquad::high_pass(1500.0, Q);
    let mut song = render(7.5, |t| {
        let rise = if (2.0..6.0).contains(&t) { ((t - 2.0) / 4.0).powi(2) } else { 0.0 };
        [high.run(noise.next()) * (0.02 + 0.2 * rise); 2]
    });
    let mut add = |at: f32, sound: Vec<f32>| {
        for (x, s) in song[(at * RATE as f32) as usize * 2..].iter_mut().zip(sound) {
            *x += s;
        }
    };
    for beat in [0.0, 0.5, 1.0, 1.5, 6.0, 6.5, 7.0] {
        add(beat, kick());
        add(beat, bass_note(55.0, 0.45));
    }
    song
}
