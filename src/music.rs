//! Turns 48 kHz stereo music into 48 kHz stereo motor signals.
//!
//! A game's sound is felt as it is. Music is taken apart instead, and each part gets a feel of its
//! own that can't be mistaken for another:
//!
//! - kick drum: a deep, round thump
//! - snare and clap: a short, rough crack
//! - hi-hats and cymbals: a tiny tick
//! - bassline: a smooth hum that follows the notes up and down
//! - voices and melody: a soft flutter
//! - a build-up: a pulse that gets faster and stronger, and one long boom when the bass drops
//!
//! Music mode plays the song a moment later than it hears it, so this can look ahead: a hit is
//! recognised by how it goes on, and still starts exactly on time.

use std::collections::VecDeque;
use std::f32::consts::TAU;

use crate::dsp::{Band, Biquad, Follower, RATE};
use crate::sounds::Noise;

/// The output is this many frames behind the input.
pub const LOOKAHEAD: usize = 40 * HOP;
/// Everything is recognised in steps of 1 ms.
const HOP: usize = RATE / 1000;
/// How many steps to remember.
const MEMORY: usize = 128;
/// About -44 dB, so near-silence is never amplified into buzzing.
const REFERENCE_FLOOR: f32 = 0.006;
const DT: f32 = 1.0 / RATE as f32;

/// How strong each part of the feel is. 1.0 is 100%.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mix {
    pub strength: f32,
    pub kicks: f32,
    /// Hi-hats too.
    pub snares: f32,
    pub bass: f32,
    pub melody: f32,
}

// Parts of the sound.
const LOW: usize = 0;
const BODY: usize = 1;
const MID: usize = 2;
const CRACK: usize = 3;
const AIR: usize = 4;

/// How loud each part is, left and right.
type Heard = [[f32; 2]; 5];

pub struct Music {
    ears: [Ear; 2],
    short_level: Follower,
    reference: Follower,
    /// Newest first.
    heard: VecDeque<Heard>,
    /// Frames into the current step.
    step: usize,
    kick: Finder,
    snare: Finder,
    hat: Finder,
    pitch: Pitch,
    tension: Tension,
    /// What the slow parts should do, newest first.
    plans: VecDeque<Plan>,
    waiting: Vec<(usize, Hit)>,
    synth: Synth,
    /// How much kick, snare, bass and melody is playing right now, for the meters.
    pub levels: [f32; 4],
}

impl Music {
    pub fn new() -> Self {
        Self {
            ears: [Ear::new(), Ear::new()],
            short_level: Follower::new(5.0, 20.0),
            reference: Follower::new(1500.0, 15000.0).starting_at(0.05),
            heard: VecDeque::from(vec![Heard::default(); MEMORY]),
            step: 0,
            kick: Finder::new(70),
            snare: Finder::new(80),
            hat: Finder::new(45),
            pitch: Pitch::new(),
            tension: Tension::new(),
            plans: VecDeque::from(vec![Plan::default(); MEMORY]),
            waiting: Vec::new(),
            synth: Synth::new(),
            levels: [0.0; 4],
        }
    }

    /// `input` and `output` are interleaved stereo of the same length.
    pub fn process(&mut self, mix: Mix, input: &[f32], output: &mut [f32]) {
        // Held briefly so the on-screen meters can catch short hits.
        self.levels = self.levels.map(|l| l * 0.8);
        for (x, y) in input.as_chunks::<2>().0.iter().zip(output.as_chunks_mut::<2>().0) {
            let x = x.map(|v| if v.is_finite() { v.clamp(-4.0, 4.0) } else { 0.0 });
            // Like a game's sound: the feel mustn't depend on how loud the song was made.
            let level = self.short_level.run((x[0] * x[0] + x[1] * x[1]) * 0.5).sqrt();
            if level > 0.001 {
                self.reference.run(level);
            }
            let gain = 0.22 / self.reference.value.max(REFERENCE_FLOOR);
            let x = x.map(|v| v * gain);
            self.ears[0].hear(x[0]);
            self.ears[1].hear(x[1]);
            self.pitch.hear((x[0] + x[1]) * 0.5);
            self.step += 1;
            if self.step == HOP {
                self.step = 0;
                self.think();
            }
            let (out, parts) = self.synth.next(mix);
            *y = out;
            for (level, part) in self.levels.iter_mut().zip(parts) {
                *level = level.max(part);
            }
        }
        for ear in &mut self.ears {
            ear.bands.iter_mut().for_each(Band::flush);
        }
        self.pitch.low.iter_mut().for_each(Biquad::flush);
        self.synth.flush();
    }

    /// Once every millisecond: what just happened, and what should be felt when it's played?
    fn think(&mut self) {
        self.heard.pop_back();
        let [l, r] = [&self.ears[0], &self.ears[1]].map(|ear| ear.level.map(|f| f.value));
        self.heard.push_front(std::array::from_fn(|part| [l[part], r[part]]));

        let lookahead = LOOKAHEAD / HOP;
        let mut hits = Vec::new();
        if let Some((ago, amp)) = self.find_kick() {
            hits.push((ago, Hit::Kick(amp)));
        }
        if let Some((ago, amp)) = self.find_snare() {
            hits.push((ago, Hit::Snare(amp)));
        }
        if let Some((ago, amp)) = self.find_hat() {
            hits.push((ago, Hit::Hat(amp)));
        }

        let now = self.heard[0].map(|[l, r]| (l + r) * 0.5);
        if let Some(size) = self.tension.run(now) {
            hits.push((8, Hit::Boom([size; 2])));
        }
        self.waiting.extend(hits.into_iter().map(|(ago, hit)| (lookahead.saturating_sub(ago), hit)));

        self.pitch.follow();
        let [low, _, mid, crack, _] = self.heard[0];
        self.plans.pop_back();
        self.plans.push_front(Plan {
            bass: [0, 1].map(|s| ((low[s] - 0.02).max(0.0) * 1.8).powf(0.7).min(1.0)),
            bass_hz: felt_hz(self.pitch.hz),
            new_note: self.pitch.new_note,
            melody: [0, 1].map(|s| ((mid[s] + 0.5 * crack[s] - 0.015).max(0.0) * 2.5).powf(0.8).min(1.0)),
            bright: (crack[0] + crack[1]) / (mid[0] + mid[1] + crack[0] + crack[1] + 1e-4),
            swell: self.tension.value,
        });

        for (left, _) in &mut self.waiting {
            *left = left.saturating_sub(1);
        }
        let synth = &mut self.synth;
        self.waiting.retain(|(left, hit)| {
            if *left == 0 {
                synth.start(*hit);
            }
            *left > 0
        });
        // Levels lag a few milliseconds behind the sound, and the pitch more.
        let plan = Plan { new_note: self.plans[lookahead - 30].new_note, ..self.plans[lookahead - 6] };
        self.synth.plan(Plan { bass_hz: self.plans[lookahead - 30].bass_hz, ..plan });
    }

    /// Loudness of some parts together, `ago` steps back.
    fn at(&self, parts: &[usize], ago: usize) -> f32 {
        parts.iter().map(|&p| (self.heard[ago][p][0] + self.heard[ago][p][1]) * 0.5).sum()
    }

    fn mean(&self, parts: &[usize], ago: std::ops::Range<usize>) -> f32 {
        let n = ago.len() as f32;
        ago.map(|i| self.at(parts, i)).sum::<f32>() / n
    }

    fn max(&self, parts: &[usize], ago: std::ops::Range<usize>) -> f32 {
        ago.map(|i| self.at(parts, i)).fold(0.0, f32::max)
    }

    /// How a hit is divided over the two grips.
    fn sides(&self, parts: &[usize], ago: std::ops::Range<usize>, amp: f32) -> [f32; 2] {
        let all = || ago.clone().flat_map(|i| parts.iter().map(move |&p| (i, p)));
        let side = |s: usize| all().map(move |(i, p)| self.heard[i][p][s]);
        let (l, r) = (side(0).sum::<f32>(), side(1).sum::<f32>());
        [l, r].map(|v| amp * v / l.max(r).max(1e-6))
    }

    /// When something started, looking back from `latest` to `earliest` steps ago.
    fn start_of(&self, parts: &[usize], latest: usize, earliest: usize) -> usize {
        let before = self.mean(parts, earliest..earliest + 12);
        let top = self.max(parts, latest..earliest);
        let line = before + 0.25 * (top - before);
        (latest..earliest).rev().find(|&i| self.at(parts, i) > line).unwrap_or(latest)
    }

    /// A kick is a jump in the low end that comes with a knock. A soft bass note has no knock.
    fn find_kick(&mut self) -> Option<(usize, [f32; 2])> {
        const WAIT: usize = 24;
        const KNOCK: [usize; 2] = [BODY, MID];
        let (now, before) = (self.at(&[LOW], 0), self.mean(&[LOW], 14..34));
        self.kick.tick(now > 1.35 * before + 0.03);
        if !self.kick.due(WAIT) {
            return None;
        }
        let (top, before) = (self.max(&[LOW], WAIT - 14..WAIT), self.mean(&[LOW], WAIT + 14..WAIT + 34));
        let quiet = self.mean(&KNOCK, WAIT + 16..WAIT + 32);
        let (knock, after) = (self.max(&KNOCK, WAIT - 10..WAIT + 16) - quiet, self.mean(&KNOCK, 0..4) - quiet);
        // A knock is over in a moment, while the overtones of a bass note go on. With a snare on top there's
        // noise for longer, but also much more of it.
        let short = after < 0.5 * knock || knock > 0.8 * top;
        // A snare on its own has a little low end too.
        let deep = top - before > 0.35 * knock || top - before > 0.6 * self.kick.strongest && self.kick.strongest > 0.3;
        let ok = top > 1.45 * before + 0.04 && knock > 0.2 * (top - before) && short && deep;
        let amp = self.kick.judge(ok, top - before * 0.5, 0.35)?;
        Some((self.start_of(&KNOCK, WAIT - 10, WAIT + 16), self.sides(&[LOW, BODY], WAIT - 14..WAIT, amp)))
    }

    /// Snares and claps are a burst of noise that lasts. The click of a kick is over at once.
    fn find_snare(&mut self) -> Option<(usize, [f32; 2])> {
        const WAIT: usize = 20;
        const NOISE: [usize; 2] = [MID, CRACK];
        let (now, before) = (self.at(&NOISE, 0), self.mean(&NOISE, 8..24));
        self.snare.tick(now > 1.5 * before + 0.04);
        if !self.snare.due(WAIT) {
            return None;
        }
        let before = |part| self.mean(&[part], WAIT + 8..WAIT + 24);
        let held = |part| self.mean(&[part], 2..WAIT - 4);
        let (mid, crack, air) = (held(MID), held(CRACK), held(AIR));
        let lasts = mid + crack > 0.55 * self.max(&NOISE, 0..WAIT + 2);
        let ok = lasts
            && crack > 1.5 * before(CRACK) + 0.02
            && mid > 1.25 * before(MID) + 0.012
            && crack > 0.4 * mid
            && mid + held(BODY) > 0.3 * air;
        let amp = self.snare.judge(ok, mid + crack, 0.4)?;
        Some((self.start_of(&NOISE, WAIT - 6, WAIT + 8), self.sides(&NOISE, 2..WAIT, amp)))
    }

    fn find_hat(&mut self) -> Option<(usize, [f32; 2])> {
        // After the kick and the snare had their say: both can be bright, and drown out a tick.
        const WAIT: usize = 34;
        let (now, before) = (self.at(&[AIR], 0), self.mean(&[AIR], 6..18));
        self.hat.tick(now > 1.5 * before + 0.015);
        if !self.hat.due(WAIT) {
            return None;
        }
        let top = self.max(&[AIR], WAIT - 8..WAIT + 2);
        let click = self.max(&[BODY], WAIT - 8..WAIT) - self.mean(&[BODY], WAIT + 6..WAIT + 18);
        let ok =
            self.snare.since > 20 && self.kick.since > 20 && top > 0.3 * self.at(&[MID], WAIT - 3) && top > 0.5 * click;
        let amp = self.hat.judge(ok, top, 0.3)?;
        Some((self.start_of(&[AIR], WAIT - 4, WAIT + 6), self.sides(&[AIR], WAIT - 8..WAIT + 2, amp)))
    }
}

/// Pushes 32 to 200 Hz together into what the motors play well. Higher notes still feel higher.
fn felt_hz(hz: f32) -> f32 {
    46.0 * (hz / 32.0).powf(0.54)
}

/// Splits up the sound of one side.
struct Ear {
    bands: [Band; 5],
    level: [Follower; 5],
}

impl Ear {
    fn new() -> Self {
        Self {
            bands: [
                Band::new(30.0, 120.0),
                Band::new(150.0, 400.0),
                Band::new(400.0, 2000.0),
                Band::new(2000.0, 6000.0),
                Band::new(7000.0, 16000.0),
            ],
            level: [
                Follower::new(2.0, 25.0),
                Follower::new(1.0, 14.0),
                Follower::new(0.7, 10.0),
                Follower::new(0.4, 8.0),
                Follower::new(0.3, 8.0),
            ],
        }
    }

    fn hear(&mut self, x: f32) {
        for (band, level) in self.bands.iter_mut().zip(&mut self.level) {
            level.run(band.run(x).abs());
        }
    }
}

/// Finds one kind of hit: something jumps up, and a moment later it's clear what it was.
struct Finder {
    /// Steps since the jump.
    jumped: Option<usize>,
    /// Steps since the last hit, and how many there have to be.
    since: usize,
    gap: usize,
    /// The strongest hit lately.
    strongest: f32,
    was_high: bool,
}

impl Finder {
    fn new(gap: usize) -> Self {
        Self { jumped: None, since: gap, gap, strongest: 0.0, was_high: false }
    }

    fn tick(&mut self, high: bool) {
        self.since = self.since.saturating_add(1);
        self.strongest *= 1.0 - 1.0 / 3000.0;
        self.jumped = match self.jumped {
            Some(ago) => Some(ago + 1),
            None if high && !self.was_high => Some(0),
            None => None,
        };
        self.was_high = high;
    }

    fn due(&mut self, wait: usize) -> bool {
        let due = self.jumped.is_some_and(|ago| ago >= wait);
        if due {
            self.jumped = None;
        }
        due
    }

    /// How strong it should feel. `least` is how much weaker than the strongest it can be.
    fn judge(&mut self, ok: bool, size: f32, least: f32) -> Option<f32> {
        if !ok || self.since < self.gap || size < least * self.strongest {
            return None;
        }
        self.since = 0;
        self.strongest = self.strongest.max(size);
        Some((size / self.strongest).sqrt() * (size * 3.5).clamp(0.4, 1.0))
    }
}

/// Follows the notes of the bassline.
struct Pitch {
    low: [Biquad; 2],
    /// The last tenth of a second at `RATE / SKIP`.
    recent: VecDeque<f32>,
    counted: usize,
    steps: usize,
    hz: f32,
    new_note: bool,
    /// A different note, and how often in a row it was heard.
    next: (f32, u32),
}

impl Pitch {
    const SKIP: usize = 24;
    const WINDOW: usize = 72;
    const LONGEST: usize = RATE / Self::SKIP / 32;
    const SHORTEST: usize = RATE / Self::SKIP / 200;

    fn new() -> Self {
        Self {
            low: [Biquad::low_pass(180.0, 0.5412), Biquad::low_pass(180.0, 1.3066)],
            recent: VecDeque::from(vec![0.0; Self::WINDOW + Self::LONGEST + 2]),
            counted: 0,
            steps: 0,
            hz: 60.0,
            new_note: false,
            next: (0.0, 0),
        }
    }

    fn hear(&mut self, x: f32) {
        let x = self.low.iter_mut().fold(x, |x, f| f.run(x));
        self.counted += 1;
        if self.counted == Self::SKIP {
            self.counted = 0;
            self.recent.pop_back();
            self.recent.push_front(x);
        }
    }

    /// Call every step.
    fn follow(&mut self) {
        self.new_note = false;
        self.steps += 1;
        if self.steps < 8 {
            return;
        }
        self.steps = 0;
        let Some(hz) = self.measure() else { return };
        if (hz / self.hz).ln().abs() < 0.045 {
            self.hz += (hz - self.hz) * 0.3;
            self.next.1 = 0;
        } else if self.next.1 > 0 && (hz / self.next.0).ln().abs() < 0.045 {
            // Heard twice, so it's no accident.
            (self.hz, self.next.1, self.new_note) = (hz, 0, true);
        } else {
            self.next = (hz, 1);
        }
    }

    /// How far to shift the sound until it matches itself.
    fn measure(&self) -> Option<f32> {
        let x: Vec<f32> = self.recent.iter().copied().collect();
        let energy = |from: usize| x[from..from + Self::WINDOW].iter().map(|v| v * v).sum::<f32>();
        let own = energy(0);
        if own < 1e-3 {
            return None;
        }
        let same = |lag: usize| {
            let sum: f32 = (0..Self::WINDOW).map(|i| x[i] * x[i + lag]).sum();
            sum / (own * energy(lag)).sqrt().max(1e-9)
        };
        let same: Vec<f32> = (0..=Self::LONGEST + 1).map(same).collect();
        let lags = Self::SHORTEST..=Self::LONGEST;
        let best = lags.clone().map(|i| same[i]).fold(0.0, f32::max);
        if best < 0.7 {
            return None;
        }
        // The first shift that's about as good as the best: twice as long would match too.
        let lag =
            lags.into_iter().find(|&i| same[i] > best * 0.93 && same[i] >= same[i - 1] && same[i] >= same[i + 1])?;
        let (a, b, c) = (same[lag - 1], same[lag], same[lag + 1]);
        let curve = a - 2.0 * b + c;
        let between = if curve < -1e-6 { (0.5 * (a - c) / curve).clamp(-0.5, 0.5) } else { 0.0 };
        Some((RATE / Self::SKIP) as f32 / (lag as f32 + between))
    }
}

/// Feels a build-up coming: the bass is gone and the rest keeps rising.
struct Tension {
    value: f32,
    low: Follower,
    /// How strong the low end is when it's there.
    usual_low: Follower,
    high: Follower,
    usual_high: Follower,
    /// Steps without bass.
    gone: u32,
}

impl Tension {
    fn new() -> Self {
        // These run once per step rather than once per frame.
        let follower = |up: f64, down: f64| Follower::new(up / HOP as f64, down / HOP as f64);
        Self {
            value: 0.0,
            low: follower(15.0, 350.0),
            usual_low: follower(2000.0, 25000.0),
            high: follower(400.0, 400.0),
            usual_high: follower(6000.0, 6000.0),
            gone: 0,
        }
    }

    /// Returns how big the boom should be when the bass drops.
    fn run(&mut self, now: [f32; 5]) -> Option<f32> {
        let low = self.low.run(now[LOW]);
        let high = self.high.run(now[MID] + now[CRACK] + now[AIR]);
        let usual_high = self.usual_high.run(high);
        let usual_low = self.usual_low.value;
        if low > 0.3 * usual_low {
            self.usual_low.run(low);
        }
        let had_bass = usual_low > 0.05;
        if had_bass && low < 0.25 * usual_low && high > 0.04 {
            self.gone = self.gone.saturating_add(1);
            if self.gone > 1000 {
                let rising = ((high / usual_high.max(1e-4) - 1.03) * 5.0).clamp(-0.5, 1.0);
                self.value = (self.value + rising / 3500.0).clamp(0.0, 1.0);
            }
            return None;
        }
        self.value = (self.value - 1.0 / 150.0).max(0.0);
        if low < 0.5 * usual_low || high <= 0.04 && low < 0.05 {
            return None;
        }
        let gone = std::mem::take(&mut self.gone);
        (gone > 2500).then_some(0.6 + 0.4 * self.value)
    }
}

/// What the parts that go on for longer should do.
#[derive(Clone, Copy, Default)]
struct Plan {
    bass: [f32; 2],
    bass_hz: f32,
    new_note: bool,
    melody: [f32; 2],
    /// 0 for a dark sound, 1 for a bright one.
    bright: f32,
    swell: f32,
}

/// Something short, and how strong it is left and right.
#[derive(Clone, Copy)]
enum Hit {
    Kick([f32; 2]),
    Snare([f32; 2]),
    Hat([f32; 2]),
    Boom([f32; 2]),
}

/// One short pulse: how strong, how old in seconds and where in its wave it is.
struct Pulse {
    amp: [f32; 2],
    age: f32,
    phase: f32,
}

impl Pulse {
    fn new() -> Self {
        Self { amp: [0.0; 2], age: 9.0, phase: 0.0 }
    }

    fn start(&mut self, amp: [f32; 2]) {
        *self = Self { amp, age: 0.0, phase: 0.0 };
    }

    /// (wave, how much is left of it)
    fn next(&mut self, hz: f32, decay: f32) -> (f32, f32) {
        if self.age > decay * 9.0 {
            return (0.0, 0.0);
        }
        self.age += DT;
        self.phase = (self.phase + hz * DT).fract();
        let left = (-self.age / decay).exp();
        ((TAU * self.phase).sin() * left, left)
    }
}

/// Makes what the motors play.
struct Synth {
    kick: Pulse,
    snare: Pulse,
    hat: Pulse,
    boom: Pulse,
    noise: Noise,
    rough: Band,
    plan: Plan,
    bass: [Follower; 2],
    bass_hz: f32,
    bass_phase: f32,
    /// 1.0 right after a note changed, so each note has a beginning.
    dip: f32,
    melody: [Follower; 2],
    melody_phase: f32,
    flutter: f32,
    swell: Follower,
    swell_phase: f32,
    throb: f32,
    out_high: [Biquad; 2],
    out_low: [Biquad; 2],
}

impl Synth {
    fn new() -> Self {
        const Q: f64 = std::f64::consts::FRAC_1_SQRT_2;
        Self {
            kick: Pulse::new(),
            snare: Pulse::new(),
            hat: Pulse::new(),
            boom: Pulse::new(),
            noise: Noise::new(11),
            rough: Band::new(110.0, 340.0),
            plan: Plan { bass_hz: 60.0, ..Plan::default() },
            bass: [Follower::new(6.0, 45.0); 2],
            bass_hz: 60.0,
            bass_phase: 0.0,
            dip: 0.0,
            melody: [Follower::new(25.0, 90.0); 2],
            melody_phase: 0.0,
            flutter: 0.0,
            swell: Follower::new(40.0, 40.0),
            swell_phase: 0.0,
            throb: 0.0,
            out_high: [Biquad::high_pass(38.0, Q); 2],
            out_low: [Biquad::low_pass(450.0, Q); 2],
        }
    }

    fn start(&mut self, hit: Hit) {
        match hit {
            Hit::Kick(amp) => self.kick.start(amp),
            Hit::Snare(amp) => self.snare.start(amp),
            Hit::Hat(amp) => self.hat.start(amp),
            Hit::Boom(amp) => self.boom.start(amp),
        }
    }

    fn plan(&mut self, plan: Plan) {
        if plan.new_note {
            self.dip = 1.0;
        }
        self.plan = plan;
    }

    /// The next frame, and how much of each part is in it.
    fn next(&mut self, mix: Mix) -> ([f32; 2], [f32; 4]) {
        let age = self.kick.age;
        let (kick, _) = self.kick.next(55.0 + 75.0 * (-age / 0.018).exp(), 0.065);
        // Until its tail is over too, or that would turn into a hum.
        let kick_near = (-(age / 0.14).powi(2)).exp();
        let age = self.boom.age;
        let (boom, boom_left) = self.boom.next(50.0 + 40.0 * (-age / 0.12).exp(), 0.32);
        let rough = self.rough.run(self.noise.next());
        let (snare, snare_left) = self.snare.next(195.0, 0.02);
        let snare = snare * 0.6 + rough * snare_left * 2.2;
        let (hat, _) = self.hat.next(260.0, 0.0045);

        self.bass_hz += (self.plan.bass_hz - self.bass_hz) * (DT / 0.006);
        self.bass_phase = (self.bass_phase + self.bass_hz * DT).fract();
        self.dip = (self.dip - DT / 0.03).max(0.0);
        let hum = (TAU * self.bass_phase).sin() * (1.0 - 0.75 * self.dip);

        self.melody_phase = (self.melody_phase + (120.0 + 110.0 * self.plan.bright) * DT).fract();
        self.flutter = (self.flutter + 28.0 * DT).fract();
        let flutter = (TAU * self.melody_phase).sin() * (0.5 + 0.5 * (TAU * self.flutter).sin());

        let swell = self.swell.run(self.plan.swell);
        self.swell_phase = (self.swell_phase + 62.0 * DT).fract();
        self.throb = (self.throb + (5.0 + 8.0 * swell) * DT).fract();
        let swelling = (TAU * self.swell_phase).sin() * (0.55 - 0.45 * (TAU * self.throb).cos()) * swell * 0.55;

        let (mut out, mut levels) = ([0.0; 2], [0.0f32; 4]);
        #[allow(clippy::needless_range_loop)] // nearly everything here comes in pairs
        for side in 0..2 {
            // A hit clears the way for itself, or it would drown in what goes on around it.
            let thump = (kick_near * self.kick.amp[side]).max(boom_left * self.boom.amp[side]);
            let room = 1.0 - 0.85 * (thump * mix.kicks).min(1.0);
            let quiet = room * (1.0 - 0.7 * (snare_left * self.snare.amp[side] * mix.snares).min(1.0));
            let parts = [
                (kick * self.kick.amp[side] + boom * self.boom.amp[side] * 0.9) * mix.kicks,
                (snare * self.snare.amp[side] * 0.9 + hat * self.hat.amp[side] * 0.5) * mix.snares,
                (hum * self.bass[side].run(self.plan.bass[side]) * 0.5 + swelling) * room * mix.bass,
                flutter * self.melody[side].run(self.plan.melody[side]) * 0.2 * quiet * mix.melody,
            ];
            let sum = self.out_high[side].run(parts.iter().sum());
            out[side] = (self.out_low[side].run(sum) * mix.strength).tanh() * 0.98;
            for (level, part) in levels.iter_mut().zip(parts) {
                *level = level.max(part.abs());
            }
        }
        (out, levels)
    }

    fn flush(&mut self) {
        self.rough.flush();
        self.out_high.iter_mut().chain(&mut self.out_low).for_each(Biquad::flush);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sounds;

    const ALL: Mix = Mix { strength: 1.0, kicks: 1.0, snares: 1.0, bass: 1.0, melody: 1.0 };
    const NONE: Mix = Mix { strength: 1.0, kicks: 0.0, snares: 0.0, bass: 0.0, melody: 0.0 };

    /// The motor signal on the song's own timeline.
    fn run(mix: Mix, song: &[f32]) -> Vec<f32> {
        let mut x = song.to_vec();
        x.extend(vec![0.0; LOOKAHEAD * 2]);
        let mut y = vec![0.0; x.len()];
        let mut music = Music::new();
        for (x, y) in x.chunks(960).zip(y.chunks_mut(960)) {
            music.process(mix, x, y);
        }
        y.split_off(LOOKAHEAD * 2)
    }

    fn silence(seconds: f32) -> Vec<f32> {
        vec![0.0; (seconds * RATE as f32) as usize * 2]
    }

    fn add(song: &mut [f32], at: f32, sound: &[f32]) {
        for (x, s) in song[(at * RATE as f32) as usize * 2..].iter_mut().zip(sound) {
            *x += s;
        }
    }

    fn left(y: &[f32], from: f32, seconds: f32) -> Vec<f32> {
        y.iter()
            .step_by(2)
            .skip((from * RATE as f32) as usize)
            .take((seconds * RATE as f32) as usize)
            .copied()
            .collect()
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
    }

    fn peak(x: &[f32]) -> f32 {
        x.iter().fold(0.0, |m, v| m.max(v.abs()))
    }

    /// The strongest frequency from 30 to 400 Hz.
    fn pitch(x: &[f32]) -> f32 {
        let power = |hz: f32| {
            let (mut re, mut im) = (0.0, 0.0);
            for (i, v) in x.iter().enumerate() {
                let w = TAU * hz * i as f32 / RATE as f32;
                re += v * w.cos();
                im += v * w.sin();
            }
            re * re + im * im
        };
        (30..400).map(|hz| (hz as f32, power(hz as f32))).fold((0.0, 0.0), |m, p| if p.1 > m.1 { p } else { m }).0
    }

    /// When pulses start, in seconds.
    fn starts(y: &[f32]) -> Vec<f32> {
        let (mut found, mut quiet) = (Vec::new(), RATE);
        for (i, v) in y.iter().step_by(2).enumerate() {
            if v.abs() > 0.03 {
                if quiet > RATE / 40 {
                    found.push(i as f32 / RATE as f32);
                }
                quiet = 0;
            } else {
                quiet += 1;
            }
        }
        found
    }

    /// Four bars at 120: kick on 1 and 3, snare on 2 and 4, hats in between, bass and a chord.
    fn band() -> Vec<f32> {
        let mut song = silence(8.5);
        for beat in 0..16 {
            let at = beat as f32 * 0.5;
            add(&mut song, at, &if beat % 2 == 0 { sounds::kick() } else { sounds::snare() });
            add(&mut song, at + 0.25, &sounds::hat());
        }
        for bar in 0..4 {
            add(&mut song, bar as f32 * 2.0, &sounds::bass_note(if bar % 2 == 0 { 55.0 } else { 41.2 }, 1.9));
            add(&mut song, bar as f32 * 2.0, &sounds::chord(2.0));
        }
        song
    }

    /// Each drum on its own in a full band: all there, on time, and none that isn't.
    #[test]
    fn every_drum_in_a_band_is_felt_once_and_on_time() {
        let song = band();
        let expected = |from: f32, every: f32| (0..40).map(|i| from + i as f32 * every).filter(|t| *t < 7.9).collect();
        let kicks: Vec<f32> = expected(0.0, 1.0);
        let snares_and_hats: Vec<f32> = {
            let mut all: Vec<f32> = expected(0.5, 1.0);
            all.extend(expected(0.25, 0.5));
            all.sort_by(f32::total_cmp);
            all
        };
        for (name, mix, want) in [
            ("kicks", Mix { kicks: 1.0, ..NONE }, kicks),
            ("snares and hats", Mix { snares: 1.0, ..NONE }, snares_and_hats),
        ] {
            let got = starts(&run(mix, &song));
            assert_eq!(got.len(), want.len(), "{name}: {got:?}");
            for (got, want) in got.iter().zip(&want) {
                assert!((got - want).abs() < 0.005, "{name}: {got} instead of {want}");
            }
        }
    }

    #[test]
    fn kick_snare_and_hat_feel_different() {
        let felt = |sound: Vec<f32>| {
            let mut song = silence(1.0);
            add(&mut song, 0.2, &sound);
            let y = left(&run(ALL, &song), 0.198, 0.3);
            let energy: f32 = y.iter().map(|v| v * v).sum();
            let mut sum = 0.0;
            let most = y.iter().position(|v| {
                sum += v * v;
                sum > 0.9 * energy
            });
            (pitch(&y), most.unwrap() as f32 * 1000.0 / RATE as f32, energy)
        };
        let (kick, snare, hat) = (felt(sounds::kick()), felt(sounds::snare()), felt(sounds::hat()));
        println!("(Hz, ms, energy): kick {kick:?}, snare {snare:?}, hat {hat:?}");
        assert!(kick.0 < 85.0 && snare.0 > 140.0 && hat.0 > 200.0, "pitch");
        assert!(kick.1 > 1.8 * snare.1 && snare.1 > 1.8 * hat.1, "length");
        assert!(kick.2 > 2.0 * snare.2 && snare.2 > 2.0 * hat.2, "strength");
    }

    #[test]
    fn the_hum_follows_the_bassline() {
        let mut song = silence(3.2);
        for (i, hz) in [41.2, 61.7, 98.0].into_iter().enumerate() {
            add(&mut song, i as f32, &sounds::bass_note(hz, 0.95));
        }
        let y = run(Mix { bass: 1.0, ..NONE }, &song);
        let notes = [0.0, 1.0, 2.0].map(|at| pitch(&left(&y, at + 0.3, 0.5)));
        for (got, hz) in notes.iter().zip([41.2, 61.7, 98.0]) {
            assert!((got / felt_hz(hz) - 1.0).abs() < 0.05, "{hz} Hz is felt as {got}");
        }
        assert!(starts(&run(Mix { kicks: 1.0, ..NONE }, &song)).is_empty(), "bass notes aren't kicks");
    }

    #[test]
    fn a_voice_is_soft_next_to_a_kick() {
        let voice = run(ALL, &sounds::voice());
        let kick = run(ALL, &sounds::kick());
        let (voice, kick) = (rms(&left(&voice, 0.3, 0.6)), rms(&left(&kick, 0.0, 0.1)));
        assert!(voice > 0.02 && voice < 0.3 * kick, "voice {voice}, kick {kick}");
    }

    #[test]
    fn a_build_up_swells_and_the_drop_is_the_biggest_thump() {
        let y = run(ALL, &sounds::drop());
        let (from, to) = (rms(&left(&y, 2.6, 0.5)), rms(&left(&y, 5.4, 0.5)));
        let (kick, drop) = (rms(&left(&y, 1.0, 0.4)), rms(&left(&y, 6.0, 0.4)));
        println!("build {from} to {to}, kick {kick}, drop {drop}");
        assert!(to > 1.8 * from, "build {from} to {to}");
        assert!(drop > 1.3 * kick, "kick {kick}, drop {drop}");
    }

    #[test]
    fn left_stays_left() {
        let mut song = sounds::kick();
        song.iter_mut().skip(1).step_by(2).for_each(|v| *v = 0.0);
        let y = run(ALL, &song);
        let right: Vec<f32> = y.iter().skip(1).step_by(2).copied().collect();
        assert!(peak(&left(&y, 0.0, 0.3)) > 0.5 && peak(&right) < 0.05);
    }

    #[test]
    fn a_quiet_song_feels_the_same() {
        let quiet: Vec<f32> = band().iter().map(|v| v * 0.1).collect();
        let (y, q) = (run(ALL, &band().repeat(4)), run(ALL, &quiet.repeat(4)));
        let (y, q) = (rms(&left(&y, 26.0, 6.0)), rms(&left(&q, 26.0, 6.0)));
        assert!((y / q - 1.0).abs() < 0.25, "{y} and {q}");
    }

    #[test]
    fn silence_and_broken_input_are_safe() {
        assert_eq!(peak(&run(ALL, &silence(2.0))), 0.0);
        let mut noise = Noise::new(3);
        let wild: Vec<f32> =
            (0..RATE * 4).map(|i| if i % 5000 == 0 { f32::NAN } else { noise.next() * 50.0 }).collect();
        let y = run(Mix { strength: 2.0, kicks: 2.0, snares: 2.0, bass: 2.0, melody: 2.0 }, &wild);
        assert!(y.iter().all(|v| v.is_finite() && v.abs() <= 0.98));
    }
}
