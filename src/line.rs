//! The song on its way from the music app to the speakers and the motors.
//!
//! The motors need a moment to get moving, so sound that is played right away is always ahead of
//! them. In music mode the sound waits here instead, together with what should be felt. The speakers
//! read one, the motors the other, each as early as it needs to be to arrive at the same time.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard};
use std::time::Instant;

use crate::dsp::RATE;
use crate::music::LOOKAHEAD;

/// Over a second of sound.
const ROOM: usize = 1 << 16;
const MS: i64 = RATE as i64 / 1000;
/// Jumps to another place in the song are blended over this many frames.
const BLEND: usize = 480;
/// Everything starts and stops this gently, in frames.
const FADE: f32 = 240.0;
/// After the app's volume changed, sound recorded before that may still arrive for this long.
const SETTLE: i64 = 120 * MS;
/// From when a signal is played to the motors until it's felt, in ms.
pub const MOTOR_LAG: i64 = 55;
/// Between filling the motors' and the speakers' buffers and when those play, in ms.
const MOTOR_BUFFER: i64 = 6;
const SPEAKER_BUFFER: i64 = 25;
/// The least the sound has to wait, so there's always some in line.
const LEAST_WAIT: i64 = 25;

/// How many ms of sound should always be waiting, so what's felt is ready before it's needed.
/// `later` is how much later than now the motors should move: the headset's own delay and the
/// user's fine-tuning.
fn wait_for(later: i64) -> i64 {
    let ahead = MOTOR_BUFFER + MOTOR_LAG - later - SPEAKER_BUFFER;
    let lookahead = LOOKAHEAD as i64 / MS;
    // In steps, so dragging the slider doesn't make the sound jump all the time.
    ((ahead + lookahead + 10).max(LEAST_WAIT) + 9) / 10 * 10
}

/// Frames are numbered from the start of the recording.
struct Line {
    sound: Vec<[f32; 2]>,
    feel: Vec<[f32; 2]>,
    /// How much was recorded.
    end: i64,
    /// Nothing before this may be played: it could be far too loud.
    safe_from: i64,
    /// A frame, and when the speakers play it, in 100 ns.
    playing: Option<(i64, i64)>,
}

impl Line {
    fn new() -> Self {
        Self { sound: vec![[0.0; 2]; ROOM], feel: vec![[0.0; 2]; ROOM], end: 0, safe_from: 0, playing: None }
    }

    /// `feel` is what the music engine made of `sound`, so it's [`LOOKAHEAD`] behind.
    fn write(&mut self, sound: &[f32], feel: &[f32]) {
        for (sound, feel) in sound.as_chunks::<2>().0.iter().zip(feel.as_chunks::<2>().0) {
            self.sound[self.end as usize % ROOM] = *sound;
            self.feel[self.end as usize % ROOM] = *feel;
            self.end += 1;
        }
    }

    fn sound(&self, at: i64) -> [f32; 2] {
        let kept = at >= self.safe_from.max(self.end - ROOM as i64).max(0) && at < self.end;
        if kept { self.sound[at as usize % ROOM] } else { [0.0; 2] }
    }

    fn feel(&self, at: i64) -> [f32; 2] {
        let at = at + LOOKAHEAD as i64;
        let kept = at >= (self.end - ROOM as i64).max(0) && at < self.end;
        if kept { self.feel[at as usize % ROOM] } else { [0.0; 2] }
    }
}

/// A place in the song that can jump without a click.
#[derive(Default)]
struct Needle {
    at: i64,
    from: i64,
    /// Frames of the last jump left to blend.
    blending: usize,
}

impl Needle {
    fn jump(&mut self, to: i64) {
        *self = Self { at: to, from: self.at, blending: BLEND };
    }

    fn next(&mut self, read: impl Fn(i64) -> [f32; 2]) -> [f32; 2] {
        let mut out = read(self.at);
        if self.blending > 0 {
            let old = self.blending as f32 / BLEND as f32;
            let from = read(self.from);
            out = [0, 1].map(|s| out[s] + (from[s] - out[s]) * old);
            self.blending -= 1;
        }
        self.at += 1;
        self.from += 1;
        out
    }
}

/// Reads the song for the speakers.
struct Speakers {
    needle: Needle,
    running: bool,
    gain: f32,
    /// The least that was waiting lately, and for how many frames that was watched.
    lowest: i64,
    watched: usize,
}

impl Speakers {
    fn new() -> Self {
        Self { needle: Needle::default(), running: false, gain: 0.0, lowest: i64::MAX, watched: 0 }
    }

    /// `wait` is how many frames should be waiting.
    fn fill(&mut self, line: &Line, wait: i64, closing: bool, out: &mut [f32]) {
        let frames = out.len() / 2;
        out.fill(0.0);
        if !self.running {
            if line.end - self.needle.at < wait + frames as i64 {
                return;
            }
            // When the app was silent for a while, there's no point in playing what's long gone.
            let at = (line.end - wait - frames as i64).max(self.needle.at);
            *self = Self { needle: Needle { at, ..Needle::default() }, running: true, ..Self::new() };
        }
        for out in out.as_chunks_mut::<2>().0 {
            let left = line.end - self.needle.at;
            if left <= 0 {
                self.running = false;
                return;
            }
            let go = !closing && self.needle.at >= line.safe_from && left as f32 > FADE;
            self.gain = (self.gain + if go { 1.0 } else { -1.0 } / FADE).clamp(0.0, 1.0);
            *out = self.needle.next(|at| line.sound(at)).map(|v| (v * self.gain).clamp(-1.0, 1.0));
        }
        self.lowest = self.lowest.min(line.end - self.needle.at);
        self.watched += frames;
        if self.watched >= RATE {
            // Longer than needed is hardly noticed, so it's not worth jumping for a little.
            let extra = self.lowest - wait;
            if !(-5 * MS..=25 * MS).contains(&extra) {
                self.needle.jump(self.needle.at + extra);
            }
            (self.lowest, self.watched) = (i64::MAX, 0);
        }
    }
}

/// Reads what should be felt for the motors.
#[derive(Default)]
struct Motors {
    needle: Needle,
    gain: f32,
    /// How far off it is, averaged.
    off: f32,
}

impl Motors {
    /// `want` is the frame that should come first, if the song is playing.
    fn fill(&mut self, line: &Line, want: Option<i64>, out: &mut [f32]) {
        if let Some(want) = want {
            let off = (want - self.needle.at) as f32;
            if off.abs() > 10.0 * MS as f32 {
                if self.gain > 0.0 {
                    self.needle.jump(want)
                } else {
                    self.needle.at = want
                };
                self.off = 0.0;
            } else {
                self.off += (off - self.off) * 0.05;
            }
        }
        for (i, out) in out.as_chunks_mut::<2>().0.iter_mut().enumerate() {
            self.gain = (self.gain + if want.is_some() { 1.0 } else { -1.0 } / FADE).clamp(0.0, 1.0);
            let v = self.needle.next(|at| line.feel(at));
            *out = v.map(|v| v * self.gain);
            // Small differences are made up one frame at a time, which can't be felt.
            if i % 16 == 0 && self.off.abs() > 24.0 {
                self.needle.at += self.off.signum() as i64;
                self.off -= self.off.signum();
            }
        }
    }
}

/// Shared by everything that has to do with one music app.
pub struct Song {
    line: Mutex<Line>,
    speakers: Mutex<Speakers>,
    motors: Mutex<Motors>,
    /// How much later the motors should move, in ms.
    later: AtomicU32,
    /// What brings the recording back to its full level, or 0 while the app isn't turned down.
    gain: AtomicU32,
    closing: AtomicBool,
    /// When something was last recorded, and when the speakers last asked for sound, in ms.
    heard: AtomicU64,
    asked: AtomicU64,
    since: Instant,
}

impl Song {
    pub fn new(later: i32) -> Self {
        Self {
            line: Mutex::new(Line::new()),
            speakers: Mutex::new(Speakers::new()),
            motors: Mutex::new(Motors::default()),
            later: AtomicU32::new(later as u32),
            gain: AtomicU32::new(0),
            closing: AtomicBool::new(false),
            heard: AtomicU64::new(0),
            asked: AtomicU64::new(0),
            since: Instant::now(),
        }
    }

    pub fn set_later(&self, ms: i32) {
        self.later.store(ms as u32, Relaxed);
    }

    fn later(&self) -> i64 {
        self.later.load(Relaxed) as i32 as i64
    }

    fn now(&self) -> u64 {
        self.since.elapsed().as_millis() as u64 + 1
    }

    fn line(&self) -> MutexGuard<'_, Line> {
        self.line.lock().unwrap()
    }

    // For whoever turns the app down.

    /// Whether sound comes in and goes out, so the app can be turned down without anyone missing it.
    pub fn is_flowing(&self) -> bool {
        let within = |at: &AtomicU64, ms| {
            let at = at.load(Relaxed);
            at != 0 && self.now().saturating_sub(at) < ms
        };
        within(&self.heard, 2000) && within(&self.asked, 500)
    }

    /// The app was turned down, and `gain` makes up for it. Or it wasn't, and `gain` is 0.
    pub fn set_gain(&self, gain: f32) {
        let mut line = self.line();
        line.safe_from = line.end + SETTLE;
        self.gain.store(gain.to_bits(), Relaxed);
    }

    /// Fades out for good, since the app is about to be heard again.
    pub fn close(&self) {
        self.closing.store(true, Relaxed);
    }

    // For the three streams.

    /// Takes in a recording. `lowered` is the level the app was turned down to, and `engine` makes
    /// something to feel out of the full sound.
    pub fn record(&self, recorded: &[f32], lowered: f32, engine: impl FnOnce(&[f32], &mut [f32])) {
        self.heard.store(self.now(), Relaxed);
        // The mixer never goes much above 1.0, so anything louder wasn't turned down.
        let loud = recorded.iter().any(|v| v.abs() > 2.0 * lowered);
        let (gain, safe) = {
            let mut line = self.line();
            let gain = f32::from_bits(self.gain.load(Relaxed));
            if gain == 0.0 || loud {
                line.safe_from = line.end + SETTLE;
            }
            (gain, line.end >= line.safe_from)
        };
        let full = |v: &f32| if safe && v.is_finite() { (v * gain).clamp(-1.0, 1.0) } else { 0.0 };
        let sound: Vec<f32> = recorded.iter().map(full).collect();
        let mut feel = vec![0.0; sound.len()];
        engine(&sound, &mut feel);
        self.line().write(&sound, &feel);
    }

    /// The next piece for the speakers, which will be played at `time`.
    pub fn play(&self, time: Option<i64>, out: &mut [f32]) {
        self.asked.store(self.now(), Relaxed);
        let mut speakers = self.speakers.lock().unwrap();
        let mut line = self.line();
        speakers.fill(&line, wait_for(self.later()) * MS, self.closing.load(Relaxed), out);
        let first = speakers.needle.at - out.len() as i64 / 2;
        line.playing = time.filter(|_| speakers.running).map(|time| (first, time));
    }

    /// The next piece for the motors, which will be played at `time`.
    pub fn feel(&self, time: Option<i64>, out: &mut [f32]) {
        let line = self.line();
        let want = line.playing.zip(time).map(|((frame, played), time)| {
            let ms = |ms: i64| ms * 10_000;
            frame + (time + ms(MOTOR_LAG - self.later()) - played) * RATE as i64 / 10_000_000
        });
        let want = want.filter(|_| !self.closing.load(Relaxed));
        self.motors.lock().unwrap().fill(&line, want, out);
    }

    /// Finds the first sound at least this loud after `time`, and says when the speakers play it.
    #[allow(dead_code)] // examples/padtest.rs
    pub fn next_loud(&self, time: i64, level: f32) -> Option<i64> {
        let line = self.line();
        let (frame, played) = line.playing?;
        let from = frame + (time - played) * RATE as i64 / 10_000_000;
        let at = (from.max(line.end - ROOM as i64)..line.end).find(|&at| line.sound(at)[0].abs() > level)?;
        Some(played + (at - frame) * 10_000_000 / RATE as i64)
    }

    /// (ms waiting, ms the motors' place is off)
    #[allow(dead_code)] // examples/padtest.rs
    pub fn health(&self) -> (f32, f32) {
        let off = self.motors.lock().unwrap().off;
        let at = self.speakers.lock().unwrap().needle.at;
        ((self.line().end - at) as f32 / MS as f32, off / MS as f32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOWERED: f32 = 1e-4;

    /// A turned down app that plays a click every half second, through the whole line. The engine
    /// is one that feels exactly what it hears. Returns what left the speakers and the motors, each
    /// on the clock they were played by.
    fn run(later: i32, motors_ahead: i64, seconds: usize) -> (Vec<f32>, Vec<f32>) {
        let song = Song::new(later);
        let mut late = vec![0.0; LOOKAHEAD * 2];
        let (mut heard, mut felt) = (Vec::new(), Vec::new());
        song.set_gain(1.0 / LOWERED);
        for step in 0..seconds * 100 {
            let recorded: Vec<f32> = (0..480)
                .flat_map(|i| [if (step * 480 + i) % (RATE / 2) < 48 { 0.5 * LOWERED } else { 0.0 }; 2])
                .collect();
            song.record(&recorded, LOWERED, |sound, feel| {
                late.extend_from_slice(sound);
                feel.copy_from_slice(&late[..sound.len()]);
                late.drain(..sound.len());
            });
            let now = step as i64 * 100_000;
            let (mut out, mut feel) = (vec![0.0; 960], vec![0.0; 960]);
            song.play(Some(now + SPEAKER_BUFFER * 10_000), &mut out);
            song.feel(Some(now + motors_ahead * 10_000), &mut feel);
            heard.extend(out.iter().step_by(2));
            felt.extend(feel.iter().step_by(2));
        }
        (heard, felt)
    }

    fn starts(x: &[f32]) -> Vec<i64> {
        (1..x.len()).filter(|&i| x[i] > 0.1 && x[i - 1] <= 0.1).map(|i| i as i64).collect()
    }

    #[test]
    fn sound_and_feel_arrive_together() {
        for later in [-60, 0, 25, 200] {
            let (heard, felt) = run(later, MOTOR_BUFFER, 6);
            // The last few, when everything has settled.
            let (heard, felt) = (starts(&heard), starts(&felt));
            assert!(heard.len() > 8, "{heard:?}");
            for heard in &heard[4..heard.len() - 2] {
                let heard = heard + (SPEAKER_BUFFER + later as i64) * MS;
                let nearest = felt.iter().map(|f| f + (MOTOR_BUFFER + MOTOR_LAG) * MS - heard).min_by_key(|d| d.abs());
                assert!(nearest.unwrap().abs() < MS, "{later} ms later: off by {nearest:?} frames");
            }
        }
    }

    #[test]
    fn nothing_too_loud_gets_through() {
        let song = Song::new(0);
        let mut most = 0.0f32;
        let mut run = |level: f32, steps: usize| {
            for _ in 0..steps {
                song.record(&[level; 960], LOWERED, |_, _| {});
                let mut out = [0.0; 960];
                song.play(None, &mut out);
                most = out.iter().fold(0.0, |m, v| m.max(v.abs()));
            }
            most
        };
        assert_eq!(run(0.3, 50), 0.0, "not turned down yet");
        song.set_gain(1.0 / LOWERED);
        assert_eq!(run(0.3, 50), 0.0, "still arriving at full level");
        assert!((run(0.3 * LOWERED, 50) - 0.3).abs() < 0.001, "turned down");
        assert_eq!(run(0.3, 1), 0.0, "back up by surprise: even what was waiting is dropped");
        assert_eq!(run(LOWERED, 5), 0.0, "and it takes a moment to trust it again");
        song.set_gain(0.0);
        assert_eq!(run(LOWERED, 50), 0.0);
    }

    #[test]
    fn a_pause_is_silent_and_nothing_is_heard_twice() {
        let song = Song::new(0);
        song.set_gain(1.0 / LOWERED);
        let (mut n, mut heard) = (0.0f32, Vec::new());
        // A slow ramp, so every frame is different. In the middle the recording stops for a while.
        for step in 0..400 {
            if !(200..300).contains(&step) {
                let x: Vec<f32> = (0..480).flat_map(|i| [(n + i as f32) / 400_000.0 * LOWERED; 2]).collect();
                n += 480.0;
                song.record(&x, LOWERED, |_, _| {});
            }
            let mut out = [0.0; 960];
            song.play(None, &mut out);
            heard.extend(out.iter().step_by(2).copied());
        }
        assert!(heard[250 * 480..290 * 480].iter().all(|v| *v == 0.0));
        let last = *heard[..240 * 480].iter().max_by(|a, b| a.total_cmp(b)).unwrap();
        let after = heard[300 * 480..].iter().copied().filter(|v| *v > last * 0.9).collect::<Vec<_>>();
        assert!(after.len() > 10_000 && after.is_sorted(), "goes on where it stopped");
    }

    #[test]
    fn closing_fades_out_quickly() {
        let song = Song::new(0);
        song.set_gain(1.0 / LOWERED);
        let mut out = [0.0; 960];
        for _ in 0..60 {
            song.record(&[0.5 * LOWERED; 960], LOWERED, |_, feel| feel.fill(0.5));
            song.play(Some(0), &mut out);
        }
        assert!(out[959] > 0.4);
        song.close();
        song.play(Some(0), &mut out);
        assert!(out[0] > 0.4 && out[959] == 0.0);
        song.feel(Some(0), &mut out);
        assert_eq!(out[959], 0.0);
    }
}
