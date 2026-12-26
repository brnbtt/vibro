//! Turns 48 kHz stereo game sound into 48 kHz stereo motor signals.
//!
//! Measured with the controller's own motion sensor, DualSense motors shake hardest near 60 Hz and
//! barely move at 30 Hz, so each part of the sound is moved to where it can be felt.

use std::f32::consts::TAU;

use crate::dsp::{Band, Biquad, Follower, RATE};

/// About -44 dB, so near-silence is never amplified into buzzing.
const REFERENCE_FLOOR: f32 = 0.006;
const DT: f32 = 1.0 / RATE as f32;

/// How strong each part of the feel is. 1.0 is 100%.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mix {
    pub strength: f32,
    pub hits: f32,
    pub rumble: f32,
    pub detail: f32,
}

/// How much of each part is playing right now, for the meters.
#[derive(Clone, Copy, Debug, Default)]
pub struct Levels {
    pub hits: f32,
    pub rumble: f32,
    pub detail: f32,
}

impl Levels {
    fn peak(&mut self, o: Levels) {
        self.hits = self.hits.max(o.hits);
        self.rumble = self.rumble.max(o.rumble);
        self.detail = self.detail.max(o.detail);
    }
}

pub struct Engine {
    left: Side,
    right: Side,
    short_level: Follower,
    reference: Follower,
    pub levels: Levels,
}

impl Engine {
    pub fn new() -> Self {
        Self {
            left: Side::new(),
            right: Side::new(),
            short_level: Follower::new(5.0, 20.0),
            reference: Follower::new(1500.0, 15000.0).starting_at(0.05),
            levels: Levels::default(),
        }
    }

    /// `input` and `output` are interleaved stereo of the same length.
    pub fn process(&mut self, mix: Mix, input: &[f32], output: &mut [f32]) {
        // Held briefly so the on-screen meters can catch short hits.
        let l = self.levels;
        self.levels = Levels { hits: l.hits * 0.8, rumble: l.rumble * 0.8, detail: l.detail * 0.8 };
        for (x, y) in input.as_chunks::<2>().0.iter().zip(output.as_chunks_mut::<2>().0) {
            let (l, r) = (clean(x[0]), clean(x[1]));

            // Track how loud the game usually is, so the feel does not depend on its volume slider.
            // It moves slowly on purpose: one boss slam must not turn down everything that follows.
            let level = self.short_level.run((l * l + r * r) * 0.5).sqrt();
            if level > 0.001 {
                self.reference.run(level);
            }
            let usual = self.reference.value.max(REFERENCE_FLOOR);
            let gain = 0.22 / usual;
            // Background noise fades away, loud moments stay.
            let contrast = (level / (usual * 1.5)).powf(0.8).min(1.0);

            y[0] = self.left.run(l * gain, contrast, mix);
            y[1] = self.right.run(r * gain, contrast, mix);
            self.levels.peak(self.left.levels);
            self.levels.peak(self.right.levels);
        }
        self.left.flush();
        self.right.flush();
    }
}

fn clean(x: f32) -> f32 {
    if x.is_finite() { x.clamp(-4.0, 4.0) } else { 0.0 }
}

/// Splits a band into "just hit" and "still going", and tires of anything that drones on.
struct Dynamics {
    fast: Follower,
    slow: Follower,
    background: Follower,
}

impl Dynamics {
    fn new() -> Self {
        Self {
            fast: Follower::new(1.5, 40.0),
            slow: Follower::new(80.0, 250.0),
            background: Follower::new(2000.0, 900.0),
        }
    }

    /// (hit, hold), both 0 to 1.
    fn run(&mut self, x: f32) -> (f32, f32) {
        let f = self.fast.run(x.abs());
        let (s, b) = (self.slow.run(f), self.background.run(f));
        let hit = ((f - 1.4 * s) / (f + 1e-5) * 1.6).clamp(0.0, 1.0);
        let fresh = ((f - 1.4 * b) / (f + 1e-5)).clamp(0.03, 1.0);
        (hit, (1.0 - hit) * fresh)
    }
}

/// A short synthetic pulse: how strong, how old and where in its wave it is.
struct Pulse {
    amp: f32,
    age: f32,
    phase: f32,
}

impl Pulse {
    fn new() -> Self {
        Self { amp: 0.0, age: 1.0, phase: 0.0 }
    }

    /// Restarts on `trigger` unless the last pulse is younger than `gap`.
    fn trigger(&mut self, trigger: bool, gap: f32) {
        self.age += DT;
        if trigger && self.age > gap {
            *self = Self { amp: 0.0, age: 0.0, phase: 0.0 };
        }
    }

    fn play(&mut self, hz: f32, decay: f32) -> f32 {
        if self.amp <= 0.0 {
            return 0.0;
        }
        self.phase += hz * DT;
        let env = self.amp * (-self.age / decay).exp();
        if env < 1e-4 {
            self.amp = 0.0;
        }
        (TAU * self.phase).sin() * env
    }
}

/// One controller grip.
struct Side {
    sub: Band,
    bass: Band,
    body: Band,
    mid: Band,
    high: Band,
    octave: Band,
    sub_dyn: Dynamics,
    bass_dyn: Dynamics,
    body_dyn: Dynamics,
    mid_dyn: Dynamics,
    hit_env: Follower,
    hold_env: Follower,
    bright: Follower,
    low: Biquad,
    low_fast: Follower,
    low_slow: Follower,
    mid_env: Follower,
    high_fast: Follower,
    high_slow: Follower,
    out_high: Biquad,
    out_low: Biquad,
    thump: Pulse,
    tick: Pulse,
    mid_phase: f32,
    levels: Levels,
}

impl Side {
    fn new() -> Self {
        const Q: f64 = std::f64::consts::FRAC_1_SQRT_2;
        Self {
            sub: Band::new(25.0, 65.0),
            bass: Band::new(65.0, 150.0),
            body: Band::new(150.0, 380.0),
            mid: Band::new(400.0, 1800.0),
            high: Band::new(2000.0, 8000.0),
            octave: Band::new(55.0, 145.0),
            sub_dyn: Dynamics::new(),
            bass_dyn: Dynamics::new(),
            body_dyn: Dynamics::new(),
            mid_dyn: Dynamics::new(),
            hit_env: Follower::new(1.0, 40.0),
            hold_env: Follower::new(10.0, 120.0),
            bright: Follower::new(10.0, 40.0),
            low: Biquad::low_pass(380.0, Q),
            low_fast: Follower::new(1.0, 30.0),
            low_slow: Follower::new(60.0, 300.0),
            mid_env: Follower::new(0.7, 6.0),
            high_fast: Follower::new(0.3, 8.0),
            high_slow: Follower::new(30.0, 120.0),
            out_high: Biquad::high_pass(38.0, Q),
            out_low: Biquad::low_pass(420.0, Q),
            thump: Pulse::new(),
            tick: Pulse::new(),
            mid_phase: 0.0,
            levels: Levels::default(),
        }
    }

    fn run(&mut self, x: f32, contrast: f32, mix: Mix) -> f32 {
        let (sub, bass, body) = (self.sub.run(x), self.bass.run(x), self.body.run(x));
        let (mid, high) = (self.mid.run(x), self.high.run(x));

        // Deep bass barely registers on these motors. Rectifying it lands it one octave up, where it does.
        let deep = self.octave.run(sub.abs()) * 2.2;

        let (hit1, hold1) = self.sub_dyn.run(sub);
        let (hit2, hold2) = self.bass_dyn.run(bass);
        let (hit3, hold3) = self.body_dyn.run(body);
        // Both are compressed, which lifts medium hits towards the big ones.
        let lift = |env: f32| (1.0 / (env + 0.05).sqrt()).min(2.5);
        let mut hits = deep * hit1 + bass * 1.3 * hit2 + body * 0.7 * hit3;
        hits *= lift(self.hit_env.run(hits.abs()));
        let mut holds = (deep * hold1 + bass * 1.3 * hold2 + body * 0.7 * hold3) * contrast * 1.6;
        holds *= lift(self.hold_env.run(holds.abs()));

        // A clean synthetic thump on top of each hit: game explosions are often too smeared to feel sharp.
        // Lightning has little bass, so bright bangs count too, but only if they last longer than a crackle.
        let bang = self.bright.run(mid.abs() + high.abs());
        // One wide filter instead of the three bands: those take 8 ms longer to notice a hit.
        let low = self.low_fast.run(self.low.run(x).abs() * 1.3 + 0.8 * bang);
        let low_before = self.low_slow.run(low);
        self.thump.trigger(low > 2.0 * low_before + 0.08, 0.08);
        if self.thump.age < 0.012 {
            self.thump.amp = self.thump.amp.max((low * 0.8).powf(0.6).min(1.0));
        }
        let (age, amp) = (self.thump.age, self.thump.amp);
        let thump = self.thump.play(62.0 + 118.0 * (-age / 0.016).exp(), 0.03 + 0.045 * amp);

        // Texture: mid-range roughness (fire, vines, scraping) rides a carrier the motors play well.
        let (hit4, hold4) = self.mid_dyn.run(mid);
        self.mid_phase = (self.mid_phase + 150.0 * DT).fract();
        let texture = (TAU * self.mid_phase).sin() * self.mid_env.run(mid.abs()) * (hit4 + 0.6 * hold4) * contrast;

        // Crackle: each sharp high-frequency edge becomes one short tick.
        let edge = self.high_fast.run(high.abs());
        let edge_before = self.high_slow.run(edge);
        self.tick.trigger(edge > 2.2 * edge_before + 0.04, 0.022);
        if self.tick.age < 0.002 {
            self.tick.amp = self.tick.amp.max((edge * 1.5).min(1.0));
        }
        let tick = self.tick.play(170.0, 0.009);

        let a = (hits + thump * 0.9) * mix.hits;
        let b = holds * mix.rumble;
        let c = (texture * 0.8 + tick * 0.6) * mix.detail;
        self.levels = Levels { hits: a.abs(), rumble: b.abs(), detail: c.abs() };
        (self.out_low.run(self.out_high.run(a + b + c)) * mix.strength).tanh() * 0.98
    }

    fn flush(&mut self) {
        for band in [&mut self.sub, &mut self.bass, &mut self.body, &mut self.mid, &mut self.high, &mut self.octave] {
            band.flush();
        }
        self.low.flush();
        self.out_high.flush();
        self.out_low.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sounds::{self, Noise};

    const DEFAULT: Mix = Mix { strength: 1.0, hits: 1.0, rumble: 0.8, detail: 0.8 };

    fn run_with(mix: Mix, x: &[f32]) -> Vec<f32> {
        let mut y = vec![0.0; x.len()];
        let mut e = Engine::new();
        for (x, y) in x.chunks(960).zip(y.chunks_mut(960)) {
            e.process(mix, x, y);
        }
        y
    }

    fn run(x: &[f32]) -> Vec<f32> {
        run_with(DEFAULT, x)
    }

    fn tone(hz: f32, seconds: f32, amp: f32) -> Vec<f32> {
        (0..(seconds * RATE as f32) as usize)
            .flat_map(|i| [(TAU * hz * i as f32 / RATE as f32).sin() * amp; 2])
            .collect()
    }

    fn window(y: &[f32], from: f32, seconds: f32) -> &[f32] {
        let at = |s: f32| (s * RATE as f32) as usize * 2;
        &y[at(from)..at(from + seconds)]
    }

    fn side(y: &[f32], ch: usize) -> Vec<f32> {
        y.iter().skip(ch).step_by(2).copied().collect()
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
    }

    fn peak(x: &[f32]) -> f32 {
        x.iter().fold(0.0, |m, v| m.max(v.abs()))
    }

    fn power(mono: &[f32], hz: f64) -> f64 {
        let (mut re, mut im) = (0.0, 0.0);
        for (i, &v) in mono.iter().enumerate() {
            let w = std::f64::consts::TAU * hz * i as f64 / RATE as f64;
            re += v as f64 * w.cos();
            im += v as f64 * w.sin();
        }
        re * re + im * im
    }

    /// A slam, thunder two seconds later, then crackles, over background noise that never stops.
    fn fight(volume: f32) -> Vec<f32> {
        let (mut noise, mut low) = (Noise::new(5), Biquad::low_pass(500.0, std::f64::consts::FRAC_1_SQRT_2));
        let mut x: Vec<f32> = (0..38 * RATE).flat_map(|_| [low.run(noise.next()) * 0.22; 2]).collect();
        for (at, sound) in [(30, sounds::slam(0.6, 0.6)), (32, sounds::thunder()), (36, sounds::crackle())] {
            for (x, s) in x[at * RATE * 2..].iter_mut().zip(sound) {
                *x += s;
            }
        }
        x.iter().map(|v| (v * volume).clamp(-1.0, 1.0)).collect()
    }

    #[test]
    fn silence_stays_silent() {
        assert_eq!(peak(&run(&vec![0.0; RATE * 4])), 0.0);
    }

    #[test]
    fn faint_hiss_is_not_amplified() {
        let mut noise = Noise::new(1);
        let hiss: Vec<f32> = (0..RATE * 4).map(|_| noise.next() * 0.0005).collect();
        assert!(peak(window(&run(&hiss), 0.5, 1.5)) < 0.03);
    }

    #[test]
    fn deep_bass_moves_up_an_octave() {
        let y = run(&tone(40.0, 1.0, 0.4));
        let y = side(window(&y, 0.05, 0.55), 0);
        assert!(power(&y, 80.0) > 4.0 * power(&y, 40.0));
    }

    #[test]
    fn slams_land_where_the_motors_are_strong() {
        let y = side(&run(&sounds::slam(0.6, 0.6)), 0);
        let bins = || (2..400).map(|i| i as f64 * 5.0);
        let total: f64 = bins().map(|f| power(&y, f)).sum();
        let inside: f64 = bins().filter(|f| (50.0..=350.0).contains(f)).map(|f| power(&y, f)).sum();
        assert!(inside / total > 0.85, "{}", inside / total);
    }

    #[test]
    fn a_constant_drone_fades_out() {
        let y = run(&tone(100.0, 9.0, 0.3));
        assert!(rms(window(&y, 8.0, 0.9)) < 0.45 * rms(window(&y, 0.2, 0.3)));
    }

    /// The first version turned everything down for 12 seconds after one big slam, which made
    /// lightning vanish in boss fights. Sounds tested one at a time never showed it.
    #[test]
    fn a_whole_fight_comes_through() {
        let y = run(&fight(1.0));
        let felt = |at, seconds| rms(window(&y, at, seconds));
        let (calm, slam, crack) = (felt(28.0, 1.9), felt(30.02, 0.15), felt(32.02, 0.15));
        let (roll, crackle) = (felt(32.2, 0.8), felt(36.2, 1.2));
        assert!(calm < 0.06, "background {calm}");
        assert!(crack > 0.4 * slam, "thunder {crack} right after slam {slam}");
        assert!(roll > 1.8 * calm, "rolling thunder {roll} over background {calm}");
        assert!(crackle > 1.3 * calm, "crackle {crackle} over background {calm}");

        let quiet = run(&fight(0.15));
        assert!(rms(window(&quiet, 32.02, 0.15)) > 0.7 * crack, "low game volume");
    }

    #[test]
    fn a_hit_on_the_left_stays_left() {
        let y = run(&sounds::slam(0.6, 0.0));
        assert!(rms(&side(&y, 0)) > 8.0 * rms(&side(&y, 1)) + 0.02);
    }

    #[test]
    fn hits_land_within_six_milliseconds() {
        let y = side(&run(&sounds::slam(0.6, 0.6)), 0);
        let start = RATE / 50; // the slam starts 20 ms in
        let felt = y[start..].iter().position(|v| v.abs() > 0.3).unwrap();
        assert!(felt * 1000 < RATE * 6, "{felt} samples");
    }

    /// Most hits aren't louder than the rest of the game.
    #[test]
    fn ordinary_hits_are_quick_too() {
        let every = RATE * 13 / 10;
        let mut slam = sounds::slam(0.05, 0.05);
        let start = slam.iter().position(|v| v.abs() > 0.004).unwrap() / 2;
        slam.resize(every * 2, 0.0);
        let y = side(&run(&slam.repeat(6)), 0);
        for i in 0..6 {
            let felt = y[i * every + start..].iter().position(|v| v.abs() > 0.3).unwrap();
            assert!(felt * 1000 < RATE * 8, "hit {i}: {felt} samples");
        }
    }

    #[test]
    fn broken_input_is_safe() {
        let mut noise = Noise::new(3);
        let wild: Vec<f32> =
            (0..RATE * 4).map(|i| if i % 5000 == 0 { f32::NAN } else { noise.next() * 50.0 }).collect();
        let y = run_with(Mix { strength: 2.0, hits: 2.0, rumble: 2.0, detail: 2.0 }, &wild);
        assert!(y.iter().all(|v| v.is_finite() && v.abs() <= 0.98));
    }

    #[test]
    fn zero_strength_is_off() {
        assert_eq!(peak(&run_with(Mix { strength: 0.0, ..DEFAULT }, &sounds::thunder())), 0.0);
    }
}
