//! How the window looks and moves: greys on near-black, white as the only accent, Segoe UI, and short,
//! soft movements (none at all when animations are off in Windows).

use std::collections::HashMap;
use std::fmt::Debug;
use std::hash::Hash;
use std::path::PathBuf;
use std::sync::Arc;

use eframe::egui::{
    self, Align, Color32, CornerRadius, FontFamily, FontId, Id, Painter, Pos2, Rect, Stroke, StrokeKind, Vec2, pos2,
};

pub const BG: Color32 = Color32::from_gray(12);
pub const WHITE: Color32 = Color32::WHITE;
/// Names and anything you can act on.
pub const TEXT: Color32 = Color32::from_gray(238);
/// Everything that's only there to be read.
pub const QUIET: Color32 = Color32::from_gray(176);
/// Links and what's off, still well readable.
pub const FAINT: Color32 = Color32::from_gray(145);

pub fn semibold() -> FontFamily {
    FontFamily::Name("semibold".into())
}

pub fn grey(v: f32) -> Color32 {
    Color32::from_gray(v.round().clamp(0.0, 255.0) as u8)
}

pub fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

pub fn blend(a: Color32, b: Color32, t: f32) -> Color32 {
    a.lerp_to_gamma(b, t.clamp(0.0, 1.0))
}

pub fn install(ctx: &egui::Context) {
    install_fonts(ctx);
    // The same look as our menus.
    let mut v = egui::Visuals::dark();
    v.panel_fill = BG;
    v.window_fill = Color32::from_gray(19);
    v.window_stroke = Stroke::new(1.0, Color32::from_gray(35));
    v.menu_corner_radius = CornerRadius::same(8);
    v.popup_shadow = egui::Shadow::NONE;
    v.override_text_color = Some(TEXT);
    ctx.set_theme(egui::ThemePreference::Dark);
    ctx.set_visuals_of(egui::Theme::Dark, v);
    ctx.global_style_mut(|s| {
        s.text_styles.insert(egui::TextStyle::Body, FontId::proportional(14.0));
        s.interaction.selectable_labels = false;
        s.spacing.menu_margin = egui::Margin::symmetric(12, 8);
    });
}

/// Windows' own Segoe UI in regular and semibold.
fn install_fonts(ctx: &egui::Context) {
    let dir =
        std::env::var_os("WINDIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows")).join("Fonts");
    let mut defs = egui::FontDefinitions::default();
    let mut load = |name: &str, file: &str| -> Option<String> {
        let bytes = std::fs::read(dir.join(file)).ok()?;
        defs.font_data.insert(name.into(), Arc::new(egui::FontData::from_owned(bytes)));
        Some(name.to_string())
    };
    let regular = load("segoe", "segoeui.ttf");
    let bold = load("segoe-semibold", "seguisb.ttf");
    let fallback = defs.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let family = |first: &Option<String>| -> Vec<String> {
        [first, &regular].into_iter().flatten().cloned().chain(fallback.iter().cloned()).collect()
    };
    defs.families.insert(FontFamily::Proportional, family(&None));
    defs.families.insert(semibold(), family(&bold));
    ctx.set_fonts(defs);
}

// ---------------------------------------------------------------------------------------------
// Drawing, always on whole pixels
// ---------------------------------------------------------------------------------------------

pub fn snap(p: &Painter, v: f32) -> f32 {
    (v * p.pixels_per_point()).round() / p.pixels_per_point()
}

pub fn snap_rect(p: &Painter, r: Rect) -> Rect {
    Rect::from_min_max(pos2(snap(p, r.min.x), snap(p, r.min.y)), pos2(snap(p, r.max.x), snap(p, r.max.y)))
}

pub fn fill(p: &Painter, r: Rect, corner: u8, color: Color32) {
    p.rect_filled(snap_rect(p, r), corner, color);
}

/// The whole number of pixels closest to `v` points that is even or odd like `other` pixels, so both can have
/// the same middle.
pub fn matching(p: &Painter, v: f32, other: f32) -> f32 {
    let odd = other.rem_euclid(2.0);
    ((v * p.pixels_per_point() - odd) / 2.0 - 0.01).round() * 2.0 + odd
}

/// One line of text, with the middle of its small letters a little below `y`. Returns where it ended up.
pub fn text(p: &Painter, x: f32, y: f32, align: Align, text: &str, font: FontId, color: Color32) -> Rect {
    let galley = p.layout_no_wrap(text.into(), font, color);
    let size = galley.size();
    // Segoe UI sits low in its line.
    let y = y - size.y / 2.0 - size.y * 0.05;
    let at = pos2(snap(p, x - size.x * align.to_factor()), snap(p, y));
    p.galley(at, galley, color);
    Rect::from_min_size(at, size)
}

/// Shows what the keyboard is on.
pub fn focus_ring(p: &Painter, r: Rect, away: f32, corner: u8) {
    p.rect_stroke(snap_rect(p, r.expand(away)), corner, Stroke::new(2.0, WHITE), StrokeKind::Outside);
}

pub fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect::from_min_size(pos2(x, y), Vec2::new(w, h))
}

pub fn around(middle: Pos2, w: f32, h: f32) -> Rect {
    Rect::from_center_size(middle, Vec2::new(w, h))
}

// ---------------------------------------------------------------------------------------------
// Movement
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy)]
pub enum Ease {
    /// For colours.
    Soft,
    /// Starts fast and settles gently.
    Glide,
    /// Goes a little too far first.
    Spring,
}

impl Ease {
    fn at(self, t: f32) -> f32 {
        match self {
            Ease::Soft => bezier([0.25, 0.1, 0.25, 1.0], t),
            Ease::Glide => bezier([0.22, 1.0, 0.36, 1.0], t),
            Ease::Spring => bezier([0.3, 1.7, 0.5, 1.0], t),
        }
    }
}

/// CSS' `cubic-bezier`.
fn bezier([x1, y1, x2, y2]: [f32; 4], t: f32) -> f32 {
    if t <= 0.0 || t >= 1.0 {
        return t.clamp(0.0, 1.0);
    }
    let curve = |a: f32, b: f32, s: f32| 3.0 * a * s * (1.0 - s).powi(2) + 3.0 * b * s * s * (1.0 - s) + s.powi(3);
    let (mut from, mut to) = (0.0, 1.0);
    for _ in 0..20 {
        let middle = (from + to) / 2.0;
        if curve(x1, x2, middle) < t { from = middle } else { to = middle }
    }
    curve(y1, y2, from)
}

struct Move {
    from: f32,
    to: f32,
    start: f64,
    secs: f32,
    ease: Ease,
}

impl Move {
    fn at(&self, now: f64) -> f32 {
        let t = if self.secs > 0.0 { (now - self.start) as f32 / self.secs } else { 1.0 };
        lerp(self.from, self.to, self.ease.at(t))
    }

    fn done(&self, now: f64) -> bool {
        now - self.start >= self.secs as f64
    }
}

/// Everything that's on its way somewhere.
#[derive(Default)]
pub struct Motion {
    moves: HashMap<Id, Move>,
    pub now: f64,
    /// Animations are off in Windows.
    pub still: bool,
    /// Something is moving, so there has to be another frame.
    pub moving: bool,
}

impl Motion {
    pub fn begin(&mut self, now: f64, still: bool) {
        (self.now, self.still, self.moving) = (now, still, false);
    }

    /// Where `id` is on its way to `to`. The first time it's already there.
    pub fn to(&mut self, id: impl Hash + Debug, to: f32, secs: f32, ease: Ease) -> f32 {
        let (now, secs) = (self.now, if self.still { 0.0 } else { secs });
        let m = self.moves.entry(Id::unique(id)).or_insert(Move { from: to, to, start: f64::MIN, secs, ease });
        if m.to != to {
            *m = Move { from: m.at(now), to, start: now, secs, ease };
        }
        self.moving |= !m.done(now);
        m.at(now)
    }

    /// Where `id` is now, if it was ever asked to go anywhere.
    pub fn at(&self, id: impl Hash + Debug) -> Option<f32> {
        self.moves.get(&Id::unique(id)).map(|m| m.at(self.now))
    }
}

/// Something on screen that fades into the next thing when it changes.
pub struct Fade<T> {
    now: Option<T>,
    before: Option<T>,
    since: f64,
}

impl<T> Default for Fade<T> {
    fn default() -> Self {
        Self { now: None, before: None, since: f64::MIN }
    }
}

impl<T: Clone + PartialEq> Fade<T> {
    /// What to draw, and how strongly.
    pub fn show(&mut self, what: T, secs: f32, motion: &mut Motion) -> impl Iterator<Item = (T, f32)> + use<T> {
        if self.now.as_ref() != Some(&what) {
            self.since = if self.now.is_none() || motion.still { f64::MIN } else { motion.now };
            self.before = self.now.replace(what);
        }
        let t = ((motion.now - self.since) as f32 / secs).min(1.0);
        motion.moving |= t < 1.0;
        let before = if t < 1.0 { self.before.clone() } else { None };
        // The old one leaves first, or both could be read through each other.
        let (out, come) = ((1.0 - t * 2.2).max(0.0), ((t - 0.4) / 0.6).max(0.0));
        [before.map(|b| (b, out)), self.now.clone().map(|n| (n, come))].into_iter().flatten()
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_of_mind_never_makes_anything_jump() {
        let mut m = Motion::default();
        m.begin(0.0, false);
        assert_eq!(m.to("x", 0.0, 0.3, Ease::Glide), 0.0);
        let mut last = 0.0;
        for i in 0..60 {
            m.begin(i as f64 * 0.01, false);
            let v = m.to("x", if (5..12).contains(&i) { 0.0 } else { 100.0 }, 0.3, Ease::Glide);
            assert!((v - last).abs() < 20.0, "from {last} to {v}");
            last = v;
        }
        assert_eq!((last, m.moving), (100.0, false));
    }

    #[test]
    fn without_animations_everything_is_there_at_once() {
        let mut m = Motion::default();
        m.begin(0.0, true);
        m.to("x", 0.0, 0.3, Ease::Spring);
        assert_eq!((m.to("x", 1.0, 0.3, Ease::Spring), m.moving), (1.0, false));
    }
}
