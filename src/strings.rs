//! The sliders for the feel: strings that shake with what the motors do right now.

use eframe::egui::{Color32, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, pos2};

use crate::theme::{self, grey, lerp, snap};

/// Below this a string is still.
pub const SILENT: f32 = 0.02;
/// The lower, the more is seen of what's quiet.
pub const QUIET: f32 = 0.6;
/// Of a slider, with room for half its handle on both sides.
pub const WIDTH: f32 = 216.0;
pub const HEIGHT: f32 = 34.0;
const EDGE: f32 = 6.0;
const TRACK: f32 = WIDTH - 2.0 * EDGE;

/// One part of the feel.
pub struct Part {
    pub name: &'static str,
    /// How many times its string bends.
    bends: f32,
    /// How fast it shakes.
    speed: f32,
    /// How long it goes on, in ms.
    ring: f32,
    /// The sound to try it with.
    pub sound: usize,
}

const fn part(name: &'static str, bends: f32, speed: f32, ring: f32, sound: usize) -> Part {
    Part { name, bends, speed, ring, sound }
}

/// The first one is everything together.
pub const GAME: [Part; 4] = [
    part("strength", 1.0, 58.0, 260.0, 3),
    part("hits", 1.0, 74.0, 170.0, 0),
    part("rumble", 2.0, 40.0, 620.0, 1),
    part("detail", 6.0, 120.0, 90.0, 2),
];
pub const MUSIC: [Part; 5] = [
    part("strength", 1.0, 58.0, 260.0, 5),
    part("kicks", 1.0, 62.0, 200.0, 0),
    part("snares", 3.0, 96.0, 120.0, 1),
    part("bass", 2.0, 46.0, 380.0, 3),
    part("melody", 5.0, 84.0, 420.0, 4),
];

/// How far a string swings for how strong its part is. Quiet parts, like a melody, have to be seen too.
fn shown(level: f32) -> f32 {
    if level > SILENT { level.powf(QUIET) } else { 0.0 }
}

/// How the strings move.
pub struct Strings {
    level: [f32; 5],
    phase: [f32; 5],
}

impl Default for Strings {
    fn default() -> Self {
        Self { level: [0.0; 5], phase: std::array::from_fn(|i| i as f32 * 1.7) }
    }
}

impl Strings {
    /// Moves on by `dt` seconds. `heard` are the levels of all parts but the first, `strength` is what the
    /// first makes of them.
    pub fn step(&mut self, parts: &[Part], dt: f32, heard: [f32; 4], strength: f32) {
        let all = (heard.iter().sum::<f32>() * strength).tanh() * 0.95;
        for (i, part) in parts.iter().enumerate() {
            self.phase[i] = (self.phase[i] + dt * part.speed * 0.62).rem_euclid(std::f32::consts::TAU);
            self.level[i] *= (-dt * 1000.0 / part.ring).exp();
            self.pluck(i, if i == 0 { all } else { shown(heard[i - 1]) });
        }
        for level in &mut self.level[parts.len()..] {
            *level = 0.0;
        }
    }

    pub fn pluck(&mut self, i: usize, level: f32) {
        self.level[i] = self.level[i].max(level.min(1.0));
    }

    pub fn level(&self, i: usize) -> f32 {
        if self.level[i] > SILENT { self.level[i] } else { 0.0 }
    }

    pub fn silent(&self) -> bool {
        self.level.iter().all(|&l| l <= SILENT)
    }

    /// Draws string `i` in the middle of `r`, up to `value` (0 to 1). `lit` is how much of its light to show,
    /// `on` how bright the handle is, `shake` how much it may move.
    #[expect(clippy::too_many_arguments)]
    pub fn draw(&self, p: &Painter, r: Rect, i: usize, part: &Part, value: f32, lit: f32, on: f32, shake: f32) {
        let scale = p.pixels_per_point();
        let (y, thin) = middle(p, r);
        let left = snap(p, r.min.x + EDGE);
        let right = snap(p, r.max.x - EDGE);
        let x = snap(p, r.min.x + EDGE + TRACK * value);
        let bar = |x0: f32, x1: f32, px: f32| {
            Rect::from_min_max(pos2(x0, y - px / scale / 2.0), pos2(x1, y + px / scale / 2.0))
        };

        p.rect_filled(bar(x, right, thin), 0, grey(48.0));

        let level = self.level(i);
        let half_waves = part.bends * 2.0;
        let swing = level * shake * 7.0 / (half_waves * 0.5 + 0.5).sqrt();
        let rest = lerp(66.0, 112.0, (lit / 0.6).min(1.0));
        let color = grey(lerp(rest, 252.0, lit * (level * 1.15).min(1.0)));
        if x - left > 2.0 {
            let wave = |swing: f32, width: f32, color: Color32| {
                let points = (0..=40).map(|k| {
                    let t = k as f32 / 40.0;
                    pos2(lerp(left, x, t), y + swing * (std::f32::consts::PI * half_waves * t).sin())
                });
                p.add(Shape::line(points.collect::<Vec<Pos2>>(), Stroke::new(width, color)));
            };
            if swing > 0.5 {
                let shadow = grey(12.0 + 50.0 * level);
                wave(swing, 4.0, shadow);
                wave(-swing, 4.0, shadow);
            }
            let thick = theme::matching(p, 5.0, thin);
            if swing > 0.1 {
                wave(swing * self.phase[i].sin(), thick / scale, color);
            } else {
                p.rect_filled(bar(left, x, thick), 0, color);
            }
        }
        let (w, h) = ((6.0 * scale).round(), theme::matching(p, 24.0, thin));
        let handle = snap(p, x - w / scale / 2.0);
        p.rect_filled(bar(handle, handle + w / scale, h), 2, grey(lerp(130.0, 236.0, on)));
    }
}

/// The height everything on a slider is centered on, and how thick its thinnest line is in pixels.
fn middle(p: &Painter, r: Rect) -> (f32, f32) {
    let scale = p.pixels_per_point();
    let thin = (2.0 * scale).round();
    ((((r.center().y * scale) - thin / 2.0).round() + thin / 2.0) / scale, thin)
}

/// The value (0 to 1) at the mouse.
pub fn value_at(r: Rect, x: f32) -> f32 {
    ((x - r.min.x - EDGE) / TRACK).clamp(0.0, 1.0)
}

/// The slider for music's timing: a frame for what you hear, and a bar for what you feel. `value` is -1 to 1,
/// `heard` and `felt` light up with the beat.
pub fn draw_sync(p: &Painter, r: Rect, value: f32, heard: f32, felt: f32) {
    let scale = p.pixels_per_point();
    let (y, thin) = middle(p, r);
    let half = thin / scale / 2.0;
    let (left, right) = (snap(p, r.min.x + EDGE), snap(p, r.max.x - EDGE));
    p.rect_filled(Rect::from_min_max(pos2(left, y - half), pos2(right, y + half)), 0, grey(48.0));

    // Widths are even in pixels, so the bar sits exactly in the middle of the frame at 0.
    let x = snap(p, r.center().x);
    let block = |x: f32, w: f32, h: f32| {
        theme::around(pos2(x, y), theme::matching(p, w, 0.0) / scale, theme::matching(p, h, thin) / scale)
    };
    let line = Stroke::new(thin / scale, grey(lerp(110.0, 250.0, heard)));
    p.rect_stroke(block(x, 14.0, 26.0), 3, line, StrokeKind::Inside);
    let x = snap(p, x + value * TRACK / 2.0);
    p.rect_filled(block(x, 6.0, 18.0), 3, grey(lerp(170.0, 255.0, felt)));
}

/// The value (-1 to 1) at the mouse.
pub fn sync_at(r: Rect, x: f32) -> f32 {
    ((x - r.center().x) / (TRACK / 2.0)).clamp(-1.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_string_rings_out_and_then_nothing_needs_drawing() {
        for parts in [&GAME[..], &MUSIC[..]] {
            let mut s = Strings::default();
            s.step(parts, 0.016, [1.0, 0.0, 0.0, 0.0], 1.0);
            assert!(s.level(0) > 0.5 && s.level(1) == 1.0 && s.level(2) == 0.0);
            let mut frames = 0;
            while !s.silent() {
                s.step(parts, 0.016, [0.0; 4], 1.0);
                frames += 1;
            }
            assert!((30..200).contains(&frames), "{frames}");
        }
    }
}
