//! Hands stereo frames from the game-sound thread to the motor thread. Sound arrives in bigger
//! steps than it's played in, and on another clock, so this keeps the line between them as short as
//! the timing allows: it slowly skips or repeats frames, and only waits longer after running dry.

use crate::dsp::RATE;

const CAPACITY: usize = 1 << 14;
/// Frames to have left after each read, normally and at most.
const SPARE: usize = 72;
const SPARE_MAX: usize = 960;
/// Extra spare frames each time sound came too late.
const SPARE_STEP: usize = 96;
/// Dry for longer than this, and the sound wasn't late: it stopped.
const STOPPED: usize = RATE / 20;

pub struct Ring {
    data: Vec<[f32; 2]>,
    written: usize,
    read: usize,
    /// Size of the latest write.
    chunk: usize,
    /// Nothing to play, and for how many frames already.
    dry: Option<usize>,
    /// Frames to hold back before playing.
    wait: usize,
    spare: usize,
    lowest: usize,
    counted: usize,
    /// Frames to skip, or to repeat if negative.
    shift: isize,
    last: [f32; 2],
    /// How often sound came too late.
    pub gaps: u32,
}

impl Ring {
    pub fn new() -> Self {
        Self {
            data: vec![[0.0; 2]; CAPACITY],
            written: 0,
            read: 0,
            chunk: 0,
            dry: Some(STOPPED),
            wait: 0,
            spare: SPARE,
            lowest: usize::MAX,
            counted: 0,
            shift: 0,
            last: [0.0; 2],
            gaps: 0,
        }
    }

    pub fn queued(&self) -> usize {
        self.written - self.read
    }

    pub fn clear(&mut self) {
        self.read = self.written;
        self.dry = Some(STOPPED);
    }

    pub fn write(&mut self, stereo: &[f32]) {
        let frames = stereo.as_chunks::<2>().0;
        for &frame in frames {
            self.data[self.written % CAPACITY] = frame;
            self.written += 1;
        }
        self.chunk = frames.len();
        if self.queued() > CAPACITY {
            self.read = self.written - self.chunk.min(CAPACITY);
        }
    }

    pub fn read(&mut self, stereo: &mut [f32]) {
        let frames = stereo.len() / 2;
        if self.queued() > 0
            && let Some(dry) = self.dry.take()
        {
            if dry < STOPPED {
                self.gaps += 1;
                self.spare = (self.spare + SPARE_STEP).min(SPARE_MAX);
            }
            // Enough to last until the next write, however the two are timed. Anything older is late already.
            let enough = self.chunk + frames + self.spare;
            self.wait = enough.saturating_sub(self.queued());
            self.read = self.read.max(self.written.saturating_sub(enough));
            self.shift = 0;
        }
        for (i, out) in stereo.as_chunks_mut::<2>().0.iter_mut().enumerate() {
            if self.wait == 0 && self.queued() > 0 {
                let repeat = i % 16 == 0 && self.shift < 0;
                if repeat {
                    self.shift += 1;
                } else {
                    if i % 16 == 0 && self.shift > 0 && self.queued() > 1 {
                        self.read += 1;
                        self.shift -= 1;
                    }
                    self.last = self.data[self.read % CAPACITY];
                    self.read += 1;
                }
            } else {
                if self.wait > 0 {
                    self.wait -= 1;
                } else {
                    self.dry = Some(self.dry.unwrap_or(0).saturating_add(1));
                }
                // Ease to a stop, so a gap is never felt as a click.
                self.last = self.last.map(|v| if v.abs() < 1e-6 { 0.0 } else { v * 0.99 });
            }
            *out = self.last;
        }

        if self.dry.is_some() || self.wait > 0 {
            (self.lowest, self.counted) = (usize::MAX, 0);
            return;
        }
        self.lowest = self.lowest.min(self.queued());
        self.counted += frames;
        if self.counted >= RATE {
            self.shift = self.lowest as isize - self.spare as isize;
            self.spare = (self.spare - 1).max(SPARE);
            (self.lowest, self.counted) = (usize::MAX, 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes 10 ms at a time and reads 3 ms at a time for `seconds`. `late` says how many
    /// milliseconds each write is late.
    fn play(ring: &mut Ring, seconds: usize, late: impl Fn(usize) -> usize) {
        let mut out = vec![0.0; 288];
        let (mut writes, mut ms) = (0, 0);
        while ms < seconds * 1000 {
            if ms >= writes * 10 + late(writes) {
                ring.write(&[0.5; 960]);
                writes += 1;
            }
            if ms % 3 == 0 {
                ring.read(&mut out);
            }
            ms += 1;
        }
    }

    #[test]
    fn steady_sound_waits_under_five_milliseconds_and_never_runs_dry() {
        let mut ring = Ring::new();
        play(&mut ring, 5, |_| 0);
        assert_eq!(ring.gaps, 0);
        // `lowest` was just before a write, so it's what every sample waits on top of the step itself.
        assert!(ring.lowest <= SPARE + 144, "{} frames", ring.lowest);
    }

    #[test]
    fn a_backlog_shrinks_without_gaps() {
        let mut ring = Ring::new();
        play(&mut ring, 1, |_| 0);
        for _ in 0..8 {
            ring.write(&[0.5; 960]); // 80 ms behind
        }
        play(&mut ring, 6, |_| 0);
        assert_eq!(ring.gaps, 0);
        assert!(ring.queued() <= 480 + SPARE + 144, "{} frames behind", ring.queued());
    }

    #[test]
    fn uneven_timing_gets_more_room_instead_of_constant_gaps() {
        let mut ring = Ring::new();
        play(&mut ring, 10, |i| if i % 7 == 0 { 8 } else { 0 });
        let settled = ring.gaps;
        play(&mut ring, 10, |i| if i % 7 == 0 { 8 } else { 0 });
        assert!(settled <= 6 && ring.gaps <= settled + 1, "{settled}, then {}", ring.gaps);
    }

    #[test]
    fn stopping_eases_to_silence_and_recovers() {
        let mut ring = Ring::new();
        let mut out = vec![0.0; 960];
        ring.write(&[0.8; 1920]);
        for _ in 0..2 {
            ring.read(&mut out);
        }
        assert_eq!(out[959], 0.8);
        for _ in 0..8 {
            ring.read(&mut out);
        }
        assert_eq!(out[959], 0.0);
        ring.write(&[0.3; 1920]);
        for _ in 0..2 {
            ring.read(&mut out);
        }
        assert_eq!((ring.gaps, out[959]), (0, 0.3));
    }
}
