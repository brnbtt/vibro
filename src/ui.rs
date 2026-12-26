//! The settings window: everything on one surface of one size, drawn at fixed places. Installing and
//! uninstalling happen in here too.

use std::fmt::Debug;
use std::hash::Hash;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Color32, CornerRadius, FontId, Id, Key, Modifiers, Painter, Rect, Response, Role, Sense, Stroke, Vec2,
    ViewportCommand, WidgetInfo, pos2, vec2,
};

use crate::config::{Config, MAX, MAX_SYNC, Mode};
use crate::fold::{Fold, HEAD, Place, Rows};
use crate::paths::{self, APP};
use crate::state::State;
use crate::strings::{self, GAME, MUSIC, Part, Strings};
use crate::theme::{
    self, Ease, FAINT, Fade, Motion, QUIET, TEXT, WHITE, around, blend, fill, grey, lerp, rect, semibold, text,
};
use crate::volume::{self, PLAYERS};
use crate::{chrome, icon, install, win};

const W: f32 = 440.0;
const H: f32 = 548.0;
const SIDE: f32 = 22.0;
const RIGHT: f32 = W - SIDE;
/// Of the row with the name and the switches.
const TOP: f32 = 50.0;
/// Where the sections start.
const SECTIONS: f32 = 84.0;
/// Where values in a section's title end.
const SUMMARY: f32 = 392.0;
/// Where the sliders start.
const SLIDER: f32 = 108.0;
/// The button at the bottom, with the space around it.
const FOOT: f32 = 60.0;

/// Button labels, in the order of [`crate::sounds::by_index`] and [`crate::sounds::music_by_index`].
const TRIES: [&str; 4] = ["slam", "thunder", "crackle", "left, right"];
const MUSIC_TRIES: [&str; 6] = ["kick", "snare", "hats", "bass", "voice", "drop"];

const FEEL: usize = 0;
const TRY: usize = 1;
const ABOUT: usize = 2;
const NAMES: [&str; 3] = ["feel", "try it", "app"];

const fn rows(mode: Mode) -> [Rows; 3] {
    let (feel, app) = match mode {
        Mode::Game => (4, 4),
        Mode::Music => (6, 3),
    };
    [
        Rows { count: feel, height: (34.0, 50.0) },
        Rows { count: 1, height: (44.0, 44.0) },
        Rows { count: app, height: (38.0, 38.0) },
    ]
}

/// What the window opens for.
#[derive(Clone, Copy, PartialEq)]
pub enum Open {
    Settings,
    Install,
    Uninstall,
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    /// Not installed yet.
    New,
    Ready,
    /// Asking whether to uninstall.
    Ask,
    Busy(Work),
    Gone,
}

#[derive(Clone, Copy, PartialEq)]
enum Work {
    Install,
    Update,
    Remove,
}

/// What's at the bottom.
#[derive(Clone, Copy, PartialEq)]
enum Foot {
    Nothing,
    Go(&'static str),
    Wait,
    KeepOrRemove,
}

/// Text that isn't always there.
#[derive(Clone, PartialEq)]
struct Message {
    text: String,
    /// The bottom of the last line, or for the big question the top of the first.
    y: f32,
    big: bool,
}

#[derive(Clone, PartialEq)]
struct Status {
    text: String,
    bad: bool,
}

type Outcome = Arc<Mutex<Option<Result<(), String>>>>;

pub fn run(open: Open) -> Result<(), String> {
    let Some(_instance) = win::SingleInstance::acquire("settings") else {
        win::focus_settings(open == Open::Uninstall);
        return Ok(());
    };
    let state = State::shared()?;
    let installed = install::is_installed();
    let mut starting = false;
    if open != Open::Uninstall && !win::agent_running() {
        // In case it crashed while a music app was turned down.
        volume::repair_from_anywhere();
        // Opening the settings also brings the agent back if it isn't running (e.g. after "quit").
        if installed && open == Open::Settings {
            starting = win::start_agent(&paths::installed_exe()).is_ok();
        }
    }
    let viewport = egui::ViewportBuilder::default()
        .with_title(APP)
        .with_inner_size([W, H])
        .with_position(win::centered([W, H]))
        .with_decorations(false)
        .with_resizable(false)
        .with_maximize_button(false)
        // Ours are sharper, see `chrome`.
        .with_icon(egui::IconData::default());
    #[cfg(feature = "demo")]
    let viewport = crate::demo::away(viewport);
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    eframe::run_native(
        APP,
        options,
        Box::new(move |cc| {
            theme::install(&cc.egui_ctx);
            #[cfg(feature = "demo")]
            cc.egui_ctx.set_zoom_factor(crate::demo::zoom());
            let mut app = SettingsApp::new(open, state, installed, starting);
            if open == Open::Install {
                app.start(Work::Install, &cc.egui_ctx);
            }
            Ok(Box::new(app))
        }),
    )
    .map_err(|e| e.to_string())
}

struct SettingsApp {
    cfg: Config,
    saved: Config,
    /// What the agent is up to.
    state: &'static State,
    opened: Instant,
    /// Until when the agent is starting, and its state doesn't mean anything yet.
    starting: f64,
    /// When the mode was changed. The agent needs a moment before it knows what plays in the new one.
    switched: f64,

    phase: Phase,
    /// The phase the keyboard was last put in the right place for.
    followed: Option<Phase>,
    /// Not the installed copy, so it can replace that one.
    can_update: bool,
    /// Just installed.
    fresh: bool,
    /// Why installing didn't work.
    failed: Option<String>,
    couldnt_save: bool,
    /// Opened from Windows Settings to uninstall, and for nothing else.
    only_to_uninstall: bool,
    /// Install, update or uninstall running on a worker thread.
    outcome: Option<Outcome>,
    changed_at: Option<f64>,

    fold: Fold,
    /// What the sections were last made to fit.
    fits: (Mode, f32),
    strings: Strings,
    drawn_at: f64,
    /// Strings to pluck after installing, and when.
    plucks: Vec<(f64, usize)>,
    kick: f32,
    kicked_at: f64,

    motion: Motion,
    status: Fade<Status>,
    message: Fade<Message>,
    foot: Fade<Foot>,
    power: Fade<bool>,
    summaries: [Fade<String>; 3],
    /// Shows what has the keyboard, once it's used.
    keys: bool,
    /// The slider that's held with the mouse.
    held: Option<Id>,
    /// The slider that was just moved, so it has to follow at once.
    by_hand: Option<usize>,
    logo: Option<(usize, egui::TextureHandle)>,
    window: Option<win::Window>,
    /// The scale the window was sized for.
    scale: f32,
}

/// What the mouse and keyboard did to something.
struct Touch {
    clicked: bool,
    /// How much of its hover and pressed looks to show.
    hover: f32,
    down: f32,
    response: Response,
}

/// What they did to a slider.
struct Slide {
    /// Where the mouse holds it.
    x: Option<f32>,
    let_go: bool,
    small_steps: i32,
    big_steps: i32,
    /// To one of its ends.
    end: Option<bool>,
    /// To a value, by a screen reader.
    to: Option<f64>,
    played: bool,
    response: Response,
}

impl Slide {
    /// The new value, if it was moved.
    fn moved(&self, value: i32, (min, max): (i32, i32), at: impl Fn(f32) -> i32) -> Option<i32> {
        let to = if let Some(x) = self.x {
            at(x)
        } else if let Some(end) = self.end {
            if end { max } else { min }
        } else if let Some(to) = self.to {
            to.round() as i32
        } else {
            value + self.small_steps * 5 + self.big_steps * 25
        };
        Some(to.clamp(min, max)).filter(|&to| to != value)
    }
}

impl SettingsApp {
    fn new(open: Open, state: &'static State, installed: bool, starting: bool) -> Self {
        let cfg = Config::load();
        Self {
            saved: cfg.clone(),
            cfg,
            state,
            opened: Instant::now(),
            starting: if starting { 1.5 } else { 0.0 },
            switched: f64::NEG_INFINITY,
            phase: match open {
                Open::Uninstall => Phase::Ask,
                Open::Settings if installed => Phase::Ready,
                Open::Settings | Open::Install => Phase::New,
            },
            followed: None,
            can_update: !paths::running_from_install_dir(),
            fresh: false,
            failed: None,
            couldnt_save: false,
            only_to_uninstall: open == Open::Uninstall,
            outcome: None,
            changed_at: None,
            fold: Fold(vec![FEEL, TRY]),
            fits: (Mode::Game, 0.0),
            strings: Strings::default(),
            drawn_at: 0.0,
            plucks: Vec::new(),
            kick: 0.0,
            kicked_at: -10.0,
            motion: Motion::default(),
            status: Fade::default(),
            message: Fade::default(),
            foot: Fade::default(),
            power: Fade::default(),
            summaries: Default::default(),
            keys: false,
            held: None,
            by_hand: None,
            logo: None,
            window: None,
            scale: 0.0,
        }
    }

    fn now(&self) -> f64 {
        self.opened.elapsed().as_secs_f64()
    }

    // -----------------------------------------------------------------------------------------
    // Installing, uninstalling and saving
    // -----------------------------------------------------------------------------------------

    fn start(&mut self, work: Work, ctx: &egui::Context) {
        self.cfg = self.cfg.clone().normalized();
        self.failed = None;
        self.phase = Phase::Busy(work);
        let cfg = self.cfg.clone();
        let outcome: Outcome = Arc::default();
        let (slot, ctx) = (outcome.clone(), ctx.clone());
        std::thread::spawn(move || {
            let result = if work == Work::Remove {
                install::uninstall();
                Ok(())
            } else {
                install::install(&cfg)
            };
            *slot.lock().unwrap() = Some(result);
            ctx.request_repaint();
        });
        self.outcome = Some(outcome);
    }

    fn finish(&mut self, work: Work, result: Result<(), String>) {
        let now = self.now();
        self.phase = match (work, &result) {
            (Work::Remove, _) => Phase::Gone,
            (Work::Install, Err(_)) => Phase::New,
            _ => Phase::Ready,
        };
        match result {
            Ok(()) => {
                self.saved = self.cfg.clone();
                self.can_update = false;
                self.starting = now + 1.5;
                if work == Work::Install {
                    self.fresh = true;
                    self.plucks = (0..self.parts().len()).map(|i| (now + i as f64 * 0.09, i)).collect();
                }
            }
            Err(e) => self.failed = Some(explain(e)),
        }
    }

    fn save(&mut self, now: f64) {
        let cfg = self.cfg.clone().normalized();
        let autostart_changed = cfg.start_with_windows != self.saved.start_with_windows;
        let result = cfg.save().and_then(|_| {
            if autostart_changed {
                install::set_autostart(cfg.start_with_windows)?;
            }
            if win::agent_running() {
                win::reload_agent();
                Ok(())
            } else {
                win::start_agent(&paths::installed_exe())
            }
        });
        self.couldnt_save = result.is_err();
        // Try again in a while if it didn't work.
        self.changed_at = Some(now + 2.0);
        if result.is_ok() {
            self.saved = self.cfg.clone();
        }
    }

    fn keep(&mut self, ctx: &egui::Context) {
        if self.only_to_uninstall {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        } else {
            self.phase = Phase::Ready;
        }
    }

    fn ask(&mut self, ctx: &egui::Context) {
        self.phase = Phase::Ask;
        ctx.request_repaint();
    }

    // -----------------------------------------------------------------------------------------
    // What there is to show
    // -----------------------------------------------------------------------------------------

    fn parts(&self) -> &'static [Part] {
        if self.cfg.mode == Mode::Music { &MUSIC } else { &GAME }
    }

    /// Part `i` of the feel in `mode`, in percent.
    fn part(cfg: &mut Config, mode: Mode, i: usize) -> &mut u32 {
        match (mode, i) {
            (Mode::Game, 0) => &mut cfg.strength,
            (Mode::Game, 1) => &mut cfg.hits,
            (Mode::Game, 2) => &mut cfg.rumble,
            (Mode::Game, _) => &mut cfg.detail,
            (Mode::Music, 0) => &mut cfg.music.strength,
            (Mode::Music, 1) => &mut cfg.music.kicks,
            (Mode::Music, 2) => &mut cfg.music.snares,
            (Mode::Music, 3) => &mut cfg.music.bass,
            (Mode::Music, _) => &mut cfg.music.melody,
        }
    }

    /// The sections are closed and out of the way.
    fn asking(&self) -> bool {
        matches!(self.phase, Phase::Ask | Phase::Gone | Phase::Busy(Work::Remove))
    }

    fn busy(&self) -> bool {
        matches!(self.phase, Phase::Busy(_))
    }

    /// The controller plays what it's told.
    fn felt(&self) -> bool {
        let s = self.state;
        self.phase == Phase::Ready && self.cfg.enabled && s.pad.load(Relaxed) != 0 && s.sound_on_pad.load(Relaxed) == 0
    }

    /// The mode has just been changed, so what the agent says is still about the other one.
    fn finding_out(&self) -> bool {
        let since = self.motion.now - self.switched;
        match self.cfg.mode {
            Mode::Game => since < 0.9,
            Mode::Music => since < 1.8 && self.state.player.load(Relaxed) == 0,
        }
    }

    fn status_now(&self) -> Status {
        let s = self.state;
        let pad = s.pad.load(Relaxed) != 0;
        let mut bad = false;
        let text = if self.phase != Phase::Ready || (!pad && self.motion.now < self.starting) {
            String::new()
        } else if !self.cfg.enabled {
            "Paused".into()
        } else if !pad {
            "Plug in your DualSense with its cable".into()
        } else if s.sound_on_pad.load(Relaxed) != 0 {
            bad = true;
            "Windows plays its sound on the controller. Switch it to headphones.".into()
        } else if s.problem.load(Relaxed) != 0 {
            bad = true;
            "Windows couldn’t play to the controller. Trying again.".into()
        } else if self.finding_out() {
            String::new()
        } else if self.cfg.mode == Mode::Music {
            let player = (s.player.load(Relaxed) as usize).checked_sub(1).and_then(|i| PLAYERS.get(i));
            player.map_or("Open Spotify or another music app".into(), |(_, name)| proper(name))
        } else {
            match (self.cfg.all_pc_sound, s.source.load(Relaxed) != 0) {
                (true, true) => "Everything on this PC",
                (true, false) => "Nothing is playing",
                (false, true) => "Path of Exile",
                (false, false) => "Waiting for Path of Exile",
            }
            .into()
        };
        Status { text, bad }
    }

    fn foot_now(&self) -> Foot {
        match self.phase {
            Phase::New | Phase::Ready if self.failed.is_some() => Foot::Go("try again"),
            Phase::New => Foot::Go("install"),
            Phase::Ready if self.can_update => Foot::Go("update"),
            Phase::Ask => Foot::KeepOrRemove,
            Phase::Busy(_) => Foot::Wait,
            Phase::Ready | Phase::Gone => Foot::Nothing,
        }
    }

    /// What to say above the bottom, and the space it needs.
    fn message_now(&self) -> (String, f32) {
        let text = match self.phase {
            Phase::New | Phase::Ready if self.failed.is_some() => return (self.failed.clone().unwrap(), 52.0),
            Phase::New => "Feel what you hear, in your controller",
            Phase::Busy(Work::Install) => "Installing",
            Phase::Busy(Work::Update) => "Updating",
            Phase::Busy(Work::Remove) => "Removing",
            Phase::Ask => "Remove vibro? Your music and your controller go back to normal.",
            Phase::Ready if self.couldnt_save => "Couldn’t save your settings. Trying again.",
            Phase::Ready if self.can_update => "Update the installed vibro to this version",
            Phase::Ready if self.fresh && self.cfg.mode == Mode::Game => {
                "Turn off vibration in the game, so you only feel this"
            }
            Phase::Ready | Phase::Gone => "",
        };
        (text.into(), if text.is_empty() || self.asking() { 0.0 } else { 34.0 })
    }

    fn summary(&self, section: usize) -> String {
        let c = &self.cfg;
        if section == TRY {
            return if c.mode == Mode::Music { MUSIC_TRIES.join(", ") } else { TRIES.join(", ") };
        }
        let on = [
            (c.all_pc_sound && c.mode == Mode::Game, "all pc sound"),
            (c.start_with_windows, "starts with windows"),
            (c.tray_icon, "tray icon"),
        ];
        let on: Vec<&str> = on.into_iter().filter(|(on, _)| *on).map(|(_, name)| name).collect();
        if on.is_empty() { "nothing on".into() } else { on.join(", ") }
    }

    // -----------------------------------------------------------------------------------------
    // Mouse and keyboard
    // -----------------------------------------------------------------------------------------

    fn touch(&mut self, ui: &egui::Ui, id: impl Hash + Debug, r: Rect, on: bool, info: WidgetInfo) -> Touch {
        let id = Id::unique(id);
        let response = ui.interact(r, id, if on { Sense::click() } else { Sense::hover() });
        response.widget_info(|| WidgetInfo { enabled: on, ..info.clone() });
        let down = on && response.is_pointer_button_down_on();
        if down {
            response.request_focus();
        }
        let hover = self.motion.to((id, "hover"), (on && response.hovered()) as u8 as f32, 0.15, Ease::Soft);
        let down = self.motion.to((id, "down"), down as u8 as f32, 0.08, Ease::Soft);
        Touch { clicked: on && response.clicked(), hover, down, response }
    }

    fn slide(&mut self, ui: &egui::Ui, id: Id, r: Rect, on: bool, info: WidgetInfo, bounds: (i32, i32)) -> Slide {
        let response = ui.interact(r, id, if on { Sense::click_and_drag() } else { Sense::hover() });
        response.widget_info(|| WidgetInfo { enabled: on, ..info.clone() });
        let mut slide = Slide {
            x: None,
            let_go: false,
            small_steps: 0,
            big_steps: 0,
            end: None,
            to: None,
            played: false,
            response,
        };
        if !on {
            return slide;
        }
        let response = &slide.response;
        if response.is_pointer_button_down_on() {
            response.request_focus();
            self.held = Some(id);
            slide.x = response.interact_pointer_pos().map(|p| p.x);
        } else if self.held == Some(id) {
            self.held = None;
            slide.let_go = true;
        }
        if response.has_focus() {
            // The arrows move the slider, not the focus.
            let filter = egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, ..Default::default() };
            ui.memory_mut(|m| m.set_focus_lock_filter(id, filter));
            slide.played = response.clicked() && !ui.input(|i| i.pointer.any_released());
            ui.input_mut(|i| {
                let mut count = |key| i.count_and_consume_key(Modifiers::NONE, key) as i32;
                slide.small_steps = count(Key::ArrowRight) + count(Key::ArrowUp);
                slide.small_steps -= count(Key::ArrowLeft) + count(Key::ArrowDown);
                slide.big_steps = count(Key::PageUp) - count(Key::PageDown);
                let (home, end) = (count(Key::Home), count(Key::End));
                slide.end = (home + end > 0).then_some(end > 0);
            });
        }
        // Screen readers can move it too.
        use egui::accesskit::{Action, ActionData};
        ui.input(|i| {
            let asked = |action| i.num_accesskit_action_requests(id, action) as i32;
            slide.small_steps += asked(Action::Increment) - asked(Action::Decrement);
            for request in i.accesskit_action_requests(id, Action::SetValue) {
                if let Some(ActionData::NumericValue(to)) = request.data {
                    slide.to = Some(to);
                }
            }
        });
        ui.ctx().accesskit_node_builder(id, |node| {
            node.set_min_numeric_value(bounds.0 as f64);
            node.set_max_numeric_value(bounds.1 as f64);
            node.set_numeric_value_step(5.0);
            for action in [Action::SetValue, Action::Increment, Action::Decrement] {
                node.add_action(action);
            }
        });
        slide
    }

    /// Shows it when the keyboard is on something.
    fn ring(&self, p: &Painter, response: &Response, r: Rect, away: f32, corner: u8) {
        if self.keys && response.has_focus() {
            theme::focus_ring(p, r, away, corner);
        }
    }

    // -----------------------------------------------------------------------------------------
    // Drawing
    // -----------------------------------------------------------------------------------------

    fn draw(&mut self, ui: &egui::Ui) {
        let ctx = ui.ctx().clone();
        let everything = ui.painter().clone();
        let gone = self.motion.to("gone", (self.phase == Phase::Gone) as u8 as f32, 0.3, Ease::Soft);
        let p = faded(&everything, 1.0 - gone);
        let music = self.motion.to("mode", (self.cfg.mode == Mode::Music) as u8 as f32, 0.32, Ease::Glide);
        self.top(ui, &everything, &p, music);
        self.status(ui, &p);

        // The sections get what's left between the status and what's at the bottom.
        let foot = self.foot_now();
        let foot_height = if foot == Foot::Nothing { 0.0 } else { FOOT };
        let (message, message_height) = self.message_now();
        let mode = self.cfg.mode;
        let places = if self.asking() {
            std::array::from_fn(|i| Place { open: false, y: SECTIONS + i as f32 * HEAD, row: 0.0, height: 0.0 })
        } else {
            let space = H - SECTIONS - foot_height - message_height;
            if self.fits != (mode, space) {
                self.fits = (mode, space);
                self.fold.make_room(&rows(mode), space, None);
            }
            self.fold.places(&rows(mode), SECTIONS, space)
        };
        for (i, place) in places.into_iter().enumerate() {
            self.section(ui, &p, i, place, music);
        }

        self.message(ui, &p, message, foot_height);
        for (shown, alpha) in self.foot.show(foot, 0.2, &mut self.motion) {
            self.foot(ui, &faded(&p, alpha), shown, shown == foot);
        }

        if self.phase == Phase::Gone {
            let p = faded(&everything, gone);
            let title = format!("{APP} is gone");
            text(&p, W / 2.0, 271.0, Align::Center, &title, FontId::new(20.0, semibold()), TEXT);
            if self.big_button(ui, &p, "close", rect(W / 2.0 - 75.0, 300.0, 150.0, 42.0), false, true) {
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        }
    }

    fn top(&mut self, ui: &egui::Ui, always: &Painter, p: &Painter, music: f32) {
        let ctx = ui.ctx();
        let scale = p.pixels_per_point();
        let size = (22.0 * scale).round() as usize;
        if self.logo.as_ref().is_none_or(|(s, _)| *s != size) {
            let image = egui::ColorImage::from_rgba_unmultiplied([size, size], &icon::rgba(size as u32));
            self.logo = Some((size, ctx.load_texture("logo", image, egui::TextureOptions::NEAREST)));
        }
        let (_, logo) = self.logo.as_ref().unwrap();
        let at = pos2(theme::snap(p, SIDE), theme::snap(p, 14.0));
        let r = Rect::from_min_size(at, Vec2::splat(size as f32 / scale));
        always.image(logo.id(), r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), WHITE);
        text(always, 55.0, 25.0, Align::Min, APP, FontId::new(18.0, semibold()), TEXT);

        let can_change = !self.asking() && !self.busy();
        let width = |s: &str, font: FontId| p.layout_no_wrap(s.into(), font, TEXT).size().x;
        let font = FontId::new(15.0, semibold());
        // From right to left, so nothing moves when "on" becomes "off".
        let end = 361.0 - width("on", FontId::proportional(14.0)) - 24.0;
        let music_r = Rect::from_min_max(pos2(end - width("music", font.clone()), 10.0), pos2(end, 40.0));
        let end = music_r.min.x - 14.0;
        let game_r = Rect::from_min_max(pos2(end - width("game", font.clone()), 10.0), pos2(end, 40.0));
        for (mode, name, r, active) in
            [(Mode::Game, "game", game_r, 1.0 - music), (Mode::Music, "music", music_r, music)]
        {
            let info = WidgetInfo::selected(Role::RadioButton, true, self.cfg.mode == mode, name);
            let touch = self.touch(ui, name, r.expand2(vec2(7.0, 0.0)), can_change, info);
            let color = blend(grey(lerp(133.0, 207.0, touch.hover)), WHITE, active);
            text(p, r.min.x, 25.8, Align::Min, name, font.clone(), color);
            self.ring(p, &touch.response, r, 2.0, 2);
            if touch.clicked && self.cfg.mode != mode {
                self.cfg.mode = mode;
                self.switched = self.motion.now;
            }
        }
        let left = lerp(game_r.min.x, music_r.min.x, music);
        let right = lerp(game_r.max.x, music_r.max.x, music);
        fill(p, Rect::from_min_max(pos2(left, 40.0), pos2(right, 42.0)), 0, WHITE);

        let has_power = self.phase == Phase::Ready;
        let power = rect(338.0, 8.0, 46.0, 34.0);
        let alpha = self.motion.to("power", has_power as u8 as f32, 0.2, Ease::Soft);
        if alpha > 0.0 {
            let p = faded(p, alpha);
            let on = self.cfg.enabled;
            let touch = self.touch(ui, "on", power, has_power, WidgetInfo::selected(Role::Switch, true, on, APP));
            let light = self.motion.to("on text", on as u8 as f32, 0.2, Ease::Soft);
            let color = grey(lerp(lerp(151.0, 238.0, light), 255.0, touch.hover));
            for (on, alpha) in self.power.show(on, 0.16, &mut self.motion) {
                let word = if on { "on" } else { "off" };
                text(&p, 361.0, 25.0, Align::Max, word, FontId::proportional(14.0), color.gamma_multiply(alpha));
            }
            self.bar(&p, "on", rect(371.0, 12.0, 8.0, 26.0), 3, on);
            self.ring(&p, &touch.response, power, 0.0, 4);
            if touch.clicked {
                self.cfg.enabled = !on;
            }
        }

        let close = rect(394.0, 0.0, 46.0, 34.0);
        let touch = self.touch(ui, "close window", close, true, WidgetInfo::labeled(Role::Button, true, "Close"));
        let red = Color32::from_rgb(196, 43, 28).gamma_multiply(touch.hover);
        always.rect_filled(close, CornerRadius { ne: 8, ..CornerRadius::ZERO }, red);
        let stroke = Stroke::new(1.1, grey(lerp(200.0, 255.0, touch.hover)));
        let c = pos2(theme::snap(p, 417.0), theme::snap(p, 17.0));
        for d in [vec2(4.6, 4.6), vec2(4.6, -4.6)] {
            always.line_segment([c - d, c + d], stroke);
        }
        self.ring(always, &touch.response, close, -4.0, 4);
        if touch.clicked {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }

        let buttons = [(true, close), (can_change, game_r), (can_change, music_r), (has_power, power)];
        chrome::set_grip(vec2(W, TOP), scale, buttons.into_iter().filter(|(on, _)| *on).map(|(_, r)| r));
    }

    fn status(&mut self, ui: &egui::Ui, p: &Painter) {
        let status = self.status_now();
        let response = self.label(ui, "status", rect(SIDE, 52.0, RIGHT - SIDE, 20.0), &status.text);
        let problem = self.state.problem.load(Relaxed);
        if status.bad && problem != 0 && self.state.sound_on_pad.load(Relaxed) == 0 {
            response.on_hover_text(format!("{problem:#010x}"));
        }
        for (status, alpha) in self.status.show(status, 0.24, &mut self.motion) {
            let (size, color) = if status.bad { (13.0, WHITE) } else { (14.0, QUIET) };
            text(p, SIDE, 62.2, Align::Min, &status.text, FontId::proportional(size), color.gamma_multiply(alpha));
        }
    }

    /// Lets screen readers read text we draw ourselves.
    fn label(&self, ui: &egui::Ui, id: &str, r: Rect, text: &str) -> Response {
        let response = ui.interact(r, Id::unique(id), Sense::hover());
        if !text.is_empty() {
            response.widget_info(|| WidgetInfo::labeled(Role::Label, true, text));
        }
        response
    }

    fn message(&mut self, ui: &egui::Ui, p: &Painter, text: String, foot: f32) {
        let big = self.phase == Phase::Ask;
        let y = if big { SECTIONS + 3.0 * HEAD + 34.0 } else { H - 14.0 - foot - 7.0 };
        let r = if big { rect(SIDE, y, RIGHT - SIDE, 50.0) } else { rect(SIDE, y - 20.0, RIGHT - SIDE, 20.0) };
        self.label(ui, "message", r, &text);
        for (m, alpha) in self.message.show(Message { text, y, big }, 0.26, &mut self.motion) {
            let (size, line, color) = if m.big { (17.0, 25.0, TEXT) } else { (14.0, 20.0, grey(181.0)) };
            let mut job = egui::text::LayoutJob::default();
            let format = egui::TextFormat {
                font_id: FontId::proportional(size),
                color: color.gamma_multiply(alpha),
                line_height: Some(line),
                valign: Align::Center,
                ..Default::default()
            };
            job.append(&m.text, 0.0, format);
            job.wrap.max_width = RIGHT - SIDE;
            job.wrap.max_rows = 2;
            job.halign = if m.big { Align::Min } else { Align::Center };
            let galley = p.layout_job(job);
            let y = if m.big { m.y } else { m.y - galley.size().y };
            let x = if m.big { SIDE } else { W / 2.0 };
            p.galley(pos2(x, theme::snap(p, y - 1.2)), galley, TEXT);
        }
    }

    /// The bar of a switch: standing when on, lying low when off.
    fn bar(&mut self, p: &Painter, id: &str, r: Rect, corner: u8, on: bool) {
        let up = self.motion.to((id, "bar"), on as u8 as f32, 0.34, Ease::Spring);
        let light = self.motion.to((id, "bar light"), on as u8 as f32, 0.2, Ease::Soft);
        let scale = p.pixels_per_point();
        let full = theme::snap_rect(p, r);
        let height = theme::matching(p, r.height() * lerp(0.25, 1.0, up), (full.height() * scale).round()) / scale;
        let corner = if height < full.height() / 2.0 { 1 } else { corner };
        p.rect_filled(around(full.center(), full.width(), height), corner, grey(lerp(104.0, 255.0, light)));
    }

    fn section(&mut self, ui: &egui::Ui, p: &Painter, i: usize, place: Place, music: f32) {
        let mut go = |what: &str, to: f32| self.motion.to((what, i), to, 0.32, Ease::Glide);
        let y = go("y", place.y);
        let height = go("height", place.height);
        let open = go("open", place.open as u8 as f32);
        // Rows keep their height while their section closes.
        let row = if place.open { place.row } else { self.motion.at(("row", i)).unwrap_or(44.0) };
        let row = self.motion.to(("row", i), row, 0.32, Ease::Glide);
        let on = !self.asking() && !self.busy();

        let r = rect(0.0, y, W, HEAD);
        let info = WidgetInfo::labeled(Role::Button, true, NAMES[i]);
        let touch = self.touch(ui, ("section", i), r, on, info);
        ui.ctx().accesskit_node_builder(touch.response.id, |node| node.set_expanded(place.open));
        let middle = y + HEAD / 2.0;
        text(p, SIDE, middle + 0.7, Align::Min, NAMES[i], FontId::new(15.0, semibold()), TEXT);
        if i == FEEL {
            self.small_strings(p, middle, music);
        } else {
            let closed = self.motion.to(("closed", i), !place.open as u8 as f32, 0.2, Ease::Soft);
            let summary = self.summary(i);
            for (summary, alpha) in self.summaries[i].show(summary, 0.18, &mut self.motion) {
                let color = grey(lerp(163.0, 214.0, touch.hover)).gamma_multiply(alpha * closed);
                text(p, SUMMARY, middle, Align::Max, &summary, FontId::proportional(14.0), color);
            }
        }
        let color = grey(lerp(142.0, 255.0, touch.hover));
        let c = pos2(411.0, theme::snap(p, middle));
        for side in [-1.0, 1.0] {
            let at = c + vec2(lerp(0.5, 2.7 * side, open), lerp(2.5 * side, 0.0, open));
            let shape = egui::epaint::RectShape::filled(around(at, 9.0, 3.0), 2, color);
            p.add(shape.with_angle(-side * std::f32::consts::FRAC_PI_4));
        }
        self.ring(p, &touch.response, r, -5.0, 4);
        if touch.clicked {
            let (mode, space) = self.fits;
            self.fold.flip(i, &rows(mode), space);
        }

        if height < 0.5 && !place.open {
            return;
        }
        let inside = theme::snap_rect(p, rect(0.0, y + HEAD, W, height));
        let clipped = p.with_clip_rect(inside);
        let usable = place.open && on;
        match i {
            FEEL => {
                self.feel(ui, &clipped, inside, row, usable, music);
                self.reset(ui, p, middle, open, usable);
            }
            TRY => self.tries(ui, &clipped, inside, usable, music),
            _ => self.app(ui, &clipped, inside, usable, music),
        }
    }

    /// All strings in small, mirrored around the first.
    fn small_strings(&mut self, p: &Painter, y: f32, music: f32) {
        let scale = p.pixels_per_point();
        let felt = self.felt();
        let (bar, step) = ((4.0 * scale).round(), (7.0 * scale).round());
        let width = lerp(6.0, 8.0, music) * step + bar;
        let center = (SUMMARY * scale).round() - width / 2.0;
        let y = theme::snap(p, y);
        for k in -4i32..=4 {
            let i = k.unsigned_abs() as usize;
            let alpha = if i == 4 { music } else { 1.0 };
            if alpha <= 0.0 {
                continue;
            }
            let value = self.shown(i, music);
            let level = if felt { self.strings.level(i).min(1.0) } else { 0.0 };
            let left = (center + k as f32 * step - bar / 2.0).round() / scale;
            let height = theme::matching(p, (value * 26.0).max(2.0), 0.0) / scale;
            let r = Rect::from_min_max(pos2(left, y - height / 2.0), pos2(left + bar / scale, y + height / 2.0));
            p.rect_filled(r, 2, grey(lerp(96.0, 250.0, level)).gamma_multiply(alpha));
        }
    }

    /// Where the slider of part `i` is on screen, 0 to 1. Between the modes it's between theirs.
    fn shown(&mut self, i: usize, music: f32) -> f32 {
        let secs = if self.by_hand == Some(i) { 0.0 } else { 0.32 };
        let mut one = |mode: Mode| {
            let value = *Self::part(&mut self.cfg, mode, i) as f32 / MAX as f32;
            self.motion.to(("value", mode == Mode::Music, i), value, secs, Ease::Glide)
        };
        let with_music = one(Mode::Music);
        if i >= GAME.len() { with_music } else { lerp(one(Mode::Game), with_music, music) }
    }

    fn reset(&mut self, ui: &egui::Ui, p: &Painter, y: f32, open: f32, usable: bool) {
        let useful = usable && !self.cfg.has_original_feel();
        let alpha = self.motion.to("reset", useful as u8 as f32, 0.2, Ease::Soft) * open;
        if alpha > 0.0 && self.link(ui, &faded(p, alpha), "reset feel", 70.0, y, useful, WHITE) {
            self.cfg.restore_feel();
            ui.memory_mut(|m| m.request_focus(slider_id(0)));
        }
    }

    #[expect(clippy::too_many_arguments)]
    fn link(&mut self, ui: &egui::Ui, p: &Painter, name: &str, x: f32, y: f32, on: bool, color: Color32) -> bool {
        let width = p.layout_no_wrap(name.into(), FontId::proportional(14.0), color).size().x;
        let r = rect(x, y - 13.0, width, 26.0);
        let touch = self.touch(ui, name, r, on, WidgetInfo::labeled(Role::Button, true, name));
        let color = blend(color, WHITE, touch.hover);
        text(p, x, y, Align::Min, name, FontId::proportional(14.0), color);
        let line = p.pixels_per_point().round().max(1.0) / p.pixels_per_point();
        fill(p, rect(x, y + 9.0, width, line), 0, color.gamma_multiply(touch.hover));
        self.ring(p, &touch.response, r, 2.0, 2);
        touch.clicked
    }

    fn feel(&mut self, ui: &egui::Ui, p: &Painter, inside: Rect, row: f32, usable: bool, music: f32) {
        let mode = self.cfg.mode;
        let felt = self.felt();
        let ready = self.phase == Phase::Ready;
        let connected = self.cfg.enabled && (!ready || self.state.pad.load(Relaxed) != 0);
        let lit = if felt {
            1.0
        } else if connected {
            0.6
        } else {
            0.0
        };
        let lit = self.motion.to("lit", lit, 0.3, Ease::Soft);
        let on = self.motion.to("handles", (!ready || self.cfg.enabled) as u8 as f32, 0.2, Ease::Soft);
        let shake = if self.motion.still { 0.0 } else { (2.0 * music - 1.0).abs() };
        let small = FontId::proportional(14.0);
        let slider =
            |i: usize| rect(SLIDER, inside.min.y + (i as f32 + 0.5) * row - 17.0, strings::WIDTH, strings::HEIGHT);

        for i in 0..MUSIC.len() {
            let r = slider(i);
            // Only music has this many.
            let extra = i >= GAME.len();
            if let Some(part) = self.parts().get(i) {
                let value = *Self::part(&mut self.cfg, mode, i) as i32;
                let range = (0, MAX as i32);
                let info = WidgetInfo::slider(true, value as f64, part.name);
                let slide = self.slide(ui, slider_id(i), r, usable, info, range);
                let at = |x| (strings::value_at(r, x) * MAX as f32).round() as i32;
                if let Some(to) = slide.moved(value, range, at) {
                    *Self::part(&mut self.cfg, mode, i) = to as u32;
                    self.by_hand = Some(i);
                }
                if slide.let_go && felt {
                    self.strings.pluck(i, 0.6);
                }
                if slide.played && felt {
                    win::try_sound(part.sound);
                }
                self.ring(p, &slide.response, r, -1.0, 3);
            } else if music <= 0.0 {
                break;
            }

            let p = &faded(p, if extra { music } else { 1.0 });
            let value = self.shown(i, music);
            let part = if !extra && music < 0.5 { &GAME[i] } else { &MUSIC[i] };
            self.strings.draw(p, r, i, part, value, lit, on, shake);

            let percent = |music: bool| {
                let value = self.motion.at(("value", music, i)).unwrap_or_default();
                format!("{}%", (value * MAX as f32).round())
            };
            let (names, values) = if extra {
                ([MUSIC[i].name; 2], [percent(true), percent(true)])
            } else {
                ([GAME[i].name, MUSIC[i].name], [percent(false), percent(true)])
            };
            let y = r.center().y;
            between(names, music, |name, alpha| {
                text(p, SIDE, y, Align::Min, name, small.clone(), grey(214.0).gamma_multiply(alpha));
            });
            between([&values[0], &values[1]], music, |value, alpha| {
                text(p, RIGHT, y, Align::Max, value, small.clone(), grey(181.0).gamma_multiply(alpha));
            });
        }
        if music > 0.0 {
            self.sync(ui, &faded(p, music), slider(MUSIC.len()), usable && mode == Mode::Music);
        }
    }

    fn sync(&mut self, ui: &egui::Ui, p: &Painter, r: Rect, usable: bool) {
        const RANGE: (i32, i32) = (-MAX_SYNC, MAX_SYNC);
        let i = MUSIC.len();
        let value = self.cfg.sync;
        let info = WidgetInfo::slider(true, value as f64, "sync, in milliseconds");
        let slide = self.slide(ui, slider_id(i), r, usable, info, RANGE);
        let at = |x| {
            let v = (strings::sync_at(r, x) * MAX_SYNC as f32).round() as i32;
            // Easy to get back to the middle.
            if v.abs() < 3 { 0 } else { v }
        };
        if let Some(to) = slide.moved(value, RANGE, at) {
            self.cfg.sync = to;
            self.by_hand = Some(i);
        }
        self.ring(p, &slide.response, r, -1.0, 3);
        if usable && slide.x.is_none() {
            slide.response.on_hover_text("Felt too late? Move it left. Too early? Move it right.");
        }

        let secs = if self.by_hand == Some(i) { 0.0 } else { 0.32 };
        let shown = self.motion.to("sync", self.cfg.sync as f32, secs, Ease::Glide);
        let since = self.motion.now - self.kicked_at;
        let pulse = |after: i32| {
            let t = (since - after.max(0) as f64 / 1000.0) as f32;
            if t < 0.0 { 0.0 } else { (1.0 - t / 0.26).max(0.0) }
        };
        strings::draw_sync(p, r, shown / MAX_SYNC as f32, pulse(-self.cfg.sync), pulse(self.cfg.sync));
        let says = match shown.round() as i32 {
            0 => "0 ms".into(),
            v if v > 0 => format!("+{v} ms"),
            v => format!("−{} ms", -v),
        };
        let small = FontId::proportional(14.0);
        text(p, SIDE, r.center().y, Align::Min, "sync", small.clone(), grey(214.0));
        text(p, RIGHT, r.center().y, Align::Max, &says, small, grey(181.0));
    }

    fn tries(&mut self, ui: &egui::Ui, p: &Painter, inside: Rect, usable: bool, music: f32) {
        let room = rect(SIDE - 4.0, 0.0, RIGHT - SIDE + 8.0, H);
        let p = &p.with_clip_rect(p.clip_rect().intersect(room));
        let felt = self.felt();
        let light = self.motion.to("tries", felt as u8 as f32, 0.2, Ease::Soft);
        // Four buttons make room for six.
        let step = lerp(100.5, 67.0, music);
        let mode = self.cfg.mode;
        for (i, music_name) in MUSIC_TRIES.into_iter().enumerate() {
            let x = SIDE + i as f32 * step;
            // The last ones come in from the right margin, and never cross it.
            let r = rect(x, inside.min.y + 6.0, (step - 6.0).min(RIGHT - x), 32.0);
            if r.width() < 10.0 {
                break;
            }
            let names = [TRIES.get(i).copied().unwrap_or_default(), music_name];
            let name = names[(mode == Mode::Music) as usize];
            let (mut hover, mut down) = (0.0, 0.0);
            if !name.is_empty() {
                let info = WidgetInfo::labeled(Role::Button, true, name);
                let touch = self.touch(ui, ("try", i), r, usable && felt, info);
                (hover, down) = (touch.hover, touch.down);
                self.ring(p, &touch.response, r, 0.0, 5);
                if touch.clicked {
                    win::try_sound(i);
                }
            }
            fill(p, r, 5, grey(lerp(lerp(lerp(22.0, 32.0, light), 53.0, hover), 230.0, down)));
            let ink = grey(lerp(lerp(128.0, 220.0, light), 16.0, down));
            let c = r.center();
            let p = &p.with_clip_rect(p.clip_rect().intersect(r));
            between(names, music, |name, alpha| {
                text(p, c.x, c.y, Align::Center, name, FontId::proportional(13.0), ink.gamma_multiply(alpha));
            });
        }
    }

    fn app(&mut self, ui: &egui::Ui, p: &Painter, inside: Rect, usable: bool, music: f32) {
        const ROW: f32 = 38.0;
        let mut y = inside.min.y;
        // Music mode always plays with the music app only, so this one makes way.
        let height = ROW * (1.0 - music);
        if height > 0.5 {
            let p = p.with_clip_rect(p.clip_rect().intersect(rect(0.0, y, W, height)));
            let usable = usable && self.cfg.mode == Mode::Game;
            let on = self.cfg.all_pc_sound;
            self.cfg.all_pc_sound = self.switch(ui, &p, "all pc sound, not just the game", y, usable, on);
            y += height;
        }
        self.cfg.start_with_windows = self.switch(ui, p, "start with windows", y, usable, self.cfg.start_with_windows);
        self.cfg.tray_icon = self.switch(ui, p, "tray icon", y + ROW, usable, self.cfg.tray_icon);

        y += 2.5 * ROW;
        let installed = self.phase == Phase::Ready;
        let alpha = self.motion.to("uninstall link", installed as u8 as f32, 0.2, Ease::Soft);
        if alpha > 0.0 && self.link(ui, &faded(p, alpha), "uninstall", SIDE, y, usable && installed, grey(163.0)) {
            self.ask(ui.ctx());
        }
        text(p, RIGHT, y, Align::Max, env!("CARGO_PKG_VERSION"), FontId::proportional(14.0), FAINT);
    }

    /// A row with a switch. Returns whether it's on now.
    fn switch(&mut self, ui: &egui::Ui, p: &Painter, name: &str, y: f32, usable: bool, on: bool) -> bool {
        let r = rect(SIDE, y, RIGHT - SIDE, 38.0);
        let info = WidgetInfo::selected(Role::Switch, true, on, name);
        let touch = self.touch(ui, name, r.intersect(p.clip_rect()), usable, info);
        let light = self.motion.to((name, "text"), on as u8 as f32, 0.2, Ease::Soft);
        let color = grey(lerp(lerp(151.0, 238.0, light), 255.0, touch.hover));
        text(p, SIDE, r.center().y, Align::Min, name, FontId::proportional(14.0), color);
        self.bar(p, name, rect(408.0, r.center().y - 10.0, 5.0, 20.0), 2, on);
        self.ring(p, &touch.response, r.expand2(vec2(8.0, -4.0)), 0.0, 4);
        on != touch.clicked
    }

    fn foot(&mut self, ui: &egui::Ui, p: &Painter, foot: Foot, usable: bool) {
        const Y: f32 = H - 18.0 - 42.0;
        let ctx = ui.ctx();
        match foot {
            Foot::Nothing => {}
            Foot::Go(name) => {
                if self.big_button(ui, p, name, rect(SIDE, Y, RIGHT - SIDE, 42.0), true, usable) {
                    let work = if self.phase == Phase::New { Work::Install } else { Work::Update };
                    self.start(work, ctx);
                }
            }
            Foot::KeepOrRemove => {
                let width = (RIGHT - SIDE - 10.0) / 2.0;
                if self.big_button(ui, p, "keep it", rect(SIDE, Y, width, 42.0), false, usable) {
                    self.keep(ctx);
                }
                if self.big_button(ui, p, "remove", rect(RIGHT - width, Y, width, 42.0), true, usable) {
                    self.start(Work::Remove, ctx);
                }
            }
            Foot::Wait => {
                let scale = p.pixels_per_point();
                let c = pos2(theme::snap(p, W / 2.0), theme::snap(p, Y + 21.0));
                for (k, height) in (-2i32..=2).zip([10.0, 20.0, 34.0, 20.0, 10.0]) {
                    let late = k.unsigned_abs() as f64 * 0.1;
                    let up = 0.5 + 0.5 * ((self.motion.now - late) * std::f64::consts::TAU).cos() as f32;
                    let up = if self.motion.still { 1.0 } else { up };
                    let height = theme::matching(p, height * lerp(0.4, 1.0, up), 0.0) / scale;
                    let r = around(pos2(theme::snap(p, c.x + k as f32 * 11.0), c.y), 6.0, height);
                    p.rect_filled(r, 2, grey(lerp(119.0, 230.0, up)));
                }
                self.motion.moving |= !self.motion.still;
            }
        }
    }

    fn big_button(&mut self, ui: &egui::Ui, p: &Painter, name: &str, r: Rect, primary: bool, usable: bool) -> bool {
        let (mut clicked, mut hover) = (false, 0.0);
        if usable {
            let touch = self.touch(ui, name, r, true, WidgetInfo::labeled(Role::Button, true, name));
            (clicked, hover) = (touch.clicked, touch.hover);
            self.ring(p, &touch.response, r, 2.0, 7);
        }
        let (back, ink) = if primary { (lerp(241.0, 255.0, hover), 17.0) } else { (lerp(41.0, 57.0, hover), 238.0) };
        fill(p, r, 5, grey(back));
        text(p, r.center().x, r.center().y, Align::Center, name, FontId::new(14.0, semibold()), grey(ink));
        clicked
    }

    /// Keeps the keyboard on something that's there when the buttons change.
    fn follow(&mut self, ctx: &egui::Context) {
        let before = self.followed.replace(self.phase);
        if before == Some(self.phase) {
            return;
        }
        let id = match (self.phase, self.foot_now()) {
            (Phase::Ask, _) => Id::unique("keep it"),
            (Phase::Gone, _) => Id::unique("close"),
            (Phase::Ready, _) if before == Some(Phase::Ask) && !self.fold.is_open(ABOUT) => {
                Id::unique(("section", ABOUT))
            }
            (Phase::Ready, _) if before == Some(Phase::Ask) => Id::unique("uninstall"),
            (Phase::New | Phase::Ready, Foot::Go(name)) => Id::unique(name),
            _ => return,
        };
        ctx.memory_mut(|m| m.request_focus(id));
        ctx.request_repaint();
    }

    /// Moves the strings on to now.
    fn step(&mut self) {
        let now = self.motion.now;
        let dt = (now - self.drawn_at).min(0.05) as f32;
        self.drawn_at = now;
        let heard = if self.felt() { self.state.levels() } else { [0.0; 4] };
        let mode = self.cfg.mode;
        let strength = *Self::part(&mut self.cfg, mode, 0) as f32 / 100.0;
        self.strings.step(self.parts(), dt, heard, strength);
        if heard[0] > self.kick + 0.15 && now - self.kicked_at > 0.1 {
            self.kicked_at = now;
        }
        self.kick = heard[0];
        let strings = &mut self.strings;
        self.plucks.retain(|&(at, i)| {
            if now >= at {
                strings.pluck(i, 0.9);
            }
            now < at
        });
    }

    /// Looks after the outside of the window: once at the start, and when its scale changes.
    fn fit_window(&mut self, ctx: &egui::Context, frame: &eframe::Frame) {
        if self.window.is_none() {
            self.window = win::Window::of(frame);
            if let Some(window) = self.window {
                chrome::take_over(window, ctx, self.state);
            }
        }
        let scale = ctx.pixels_per_point();
        if let Some(window) = self.window
            && self.scale != scale
        {
            self.scale = scale;
            chrome::resize(window, vec2(W, H) * scale);
        }
    }
}

fn slider_id(i: usize) -> Id {
    Id::unique(("slider", i))
}

fn faded(p: &Painter, alpha: f32) -> Painter {
    let mut p = p.clone();
    p.multiply_opacity(alpha);
    p
}

/// Draws the first in game mode and the second in music mode. While changing, one leaves before the other comes.
fn between([game, music]: [&str; 2], t: f32, mut draw: impl FnMut(&str, f32)) {
    if game == music {
        return draw(game, 1.0);
    }
    for (what, alpha) in [(game, 1.0 - t * 2.0), (music, t * 2.0 - 1.0)] {
        if alpha > 0.0 && !what.is_empty() {
            draw(what, alpha);
        }
    }
}

/// The name of a music app the way it writes it itself.
fn proper(name: &str) -> String {
    match name {
        "itunes" => return "iTunes".into(),
        "youtube music" => return "YouTube Music".into(),
        "musicbee" => return "MusicBee".into(),
        "tidal" | "aimp" => return name.to_uppercase(),
        "foobar2000" => return name.into(),
        _ => {}
    }
    let word = |w: &str| w[..1].to_uppercase() + &w[1..];
    name.split(' ').map(word).collect::<Vec<_>>().join(" ")
}

/// What to say when installing didn't work.
fn explain(error: String) -> String {
    // Windows' error 32 is a file that's in use, which can only be the vibro that's running.
    if error.contains("in use") || error.contains("os error 32") {
        return "Couldn’t install. Quit vibro from the taskbar, then try again.".into();
    }
    error
}

impl eframe::App for SettingsApp {
    /// Also runs while nobody can see the window.
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        let now = self.now();
        if let Phase::Busy(work) = self.phase
            && let Some(result) = self.outcome.as_ref().and_then(|o| o.lock().unwrap().take())
        {
            self.outcome = None;
            self.finish(work, result);
        }
        if chrome::was_asked_to_uninstall() && self.phase == Phase::Ready {
            self.ask(ctx);
        }
        if self.phase != Phase::Ready {
            return;
        }
        // Settings save themselves a moment after the last change.
        if self.cfg != self.saved {
            let since = now - *self.changed_at.get_or_insert(now);
            if since > 0.4 && !ctx.egui_is_using_pointer() {
                self.save(now);
            }
            if self.cfg != self.saved {
                ctx.request_repaint_after(Duration::from_millis(100));
            }
            return;
        }
        self.changed_at = None;
        // They may also change on disk, when it's paused from the tray.
        if chrome::settings_changed() {
            self.cfg = Config::load();
            self.saved = self.cfg.clone();
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.fit_window(&ctx, frame);
        self.motion.begin(self.now(), chrome::still());
        self.by_hand = None;
        ui.input(|i| {
            for event in &i.events {
                match event {
                    egui::Event::Key { key, pressed: true, .. } => {
                        let moves = [Key::Tab, Key::ArrowUp, Key::ArrowDown, Key::ArrowLeft, Key::ArrowRight];
                        self.keys |= moves.contains(key);
                    }
                    egui::Event::PointerButton { pressed: true, .. } => self.keys = false,
                    _ => {}
                }
            }
        });
        if self.phase == Phase::Ask && ui.input(|i| i.key_pressed(Key::Escape)) {
            self.keep(&ctx);
        }

        self.step();
        self.draw(ui);
        self.follow(&ctx);

        // Nobody sees it, or nothing moves: then there's nothing to draw either.
        let ringing = !self.strings.silent() || !self.plucks.is_empty();
        let next = if self.motion.moving {
            Some(8)
        } else if ringing {
            Some(if ctx.input(|i| i.focused) { 16 } else { 33 })
        } else {
            None
        };
        let next = next.filter(|_| chrome::seen());
        chrome::drawing(next.is_some());
        if let Some(ms) = next {
            ctx.request_repaint_after(Duration::from_millis(ms));
        }
        if self.motion.now < self.starting || self.finding_out() {
            ctx.request_repaint_after(Duration::from_millis(300));
        }
    }

    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] {
        theme::BG.to_normalized_gamma_f32()
    }

    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        match self.phase {
            Phase::Ready if self.cfg != self.saved => self.save(self.now()),
            // It couldn't go while this window was open.
            Phase::Gone => install::remove_folder(),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn music_apps_are_called_what_they_call_themselves() {
        let names: Vec<String> = PLAYERS.iter().map(|(_, name)| proper(name)).collect();
        for name in ["Spotify", "Apple Music", "iTunes", "YouTube Music", "TIDAL"] {
            assert!(names.iter().any(|n| n == name), "{name} in {names:?}");
        }
    }

    #[test]
    fn every_slider_has_a_setting_of_its_own() {
        for (mode, count) in [(Mode::Game, GAME.len()), (Mode::Music, MUSIC.len())] {
            let mut cfg = Config::default();
            for i in 0..count {
                *SettingsApp::part(&mut cfg, mode, i) = i as u32 + 1;
            }
            for i in 0..count {
                assert_eq!(*SettingsApp::part(&mut cfg, mode, i), i as u32 + 1);
            }
        }
    }
}
