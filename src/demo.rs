//! A stand-in for everything outside the window, for pictures and measurements (`--features demo`, never in
//! a normal build). It has its own names and folder, so it can't touch the installed vibro, the registry,
//! any app's volume or the controller. What the "agent" is up to comes from `scene.json` in the folder.

use std::cell::RefCell;
use std::path::PathBuf;
use std::ptr::null_mut;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

use serde::Deserialize;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, DispatchMessageW, GetMessageW, MSG, PostQuitMessage, SetTimer, WM_TIMER,
};

use crate::config::{Config, Mode};
use crate::state::State;
use crate::win::{WM_AGENT_QUIT, WM_AGENT_RELOAD, WM_AGENT_TRY};
use crate::{paths, tray};

/// In place of "vibro" in everything Windows knows by name.
pub const SCOPE: &str = "vibro.demo";

pub fn folder() -> PathBuf {
    std::env::var_os("VIBRO_DEMO").map(PathBuf::from).expect("VIBRO_DEMO is the folder to use")
}

/// The scale to draw at instead of the screen's.
pub fn scale() -> Option<f32> {
    std::env::var("VIBRO_DEMO_SCALE").ok()?.parse().ok()
}

/// egui's zoom that gives this scale.
pub fn zoom() -> f32 {
    // SAFETY: no preconditions.
    let screen = unsafe { windows_sys::Win32::UI::HiDpi::GetDpiForSystem() }.max(96) as f32 / 96.0;
    scale().map_or(1.0, |s| s / screen)
}

/// Off the screen and in the background, so taking pictures bothers nobody.
pub fn away(v: eframe::egui::ViewportBuilder) -> eframe::egui::ViewportBuilder {
    if std::env::var_os("VIBRO_DEMO_AWAY").is_none() {
        return v;
    }
    v.with_position([-4000.0, 100.0]).with_active(false).with_taskbar(false)
}

fn removed() -> PathBuf {
    folder().join("removed")
}

pub fn is_installed() -> bool {
    !removed().exists()
}

pub fn install(cfg: &Config) -> Result<(), String> {
    std::thread::sleep(Duration::from_millis(1500));
    if folder().join("fail").exists() {
        return Err(format!("Couldn't copy vibro to {}: it's in use", paths::installed_exe().display()));
    }
    let _ = std::fs::remove_file(removed());
    cfg.save().map_err(|e| e.to_string())?;
    crate::win::start_agent(&paths::installed_exe()).map_err(|e| e.to_string())
}

pub fn uninstall() {
    crate::win::stop_agent();
    let _ = std::fs::write(removed(), "");
}

#[derive(Deserialize, Clone)]
#[serde(default)]
struct Scene {
    pad: bool,
    source: bool,
    sound_on_pad: bool,
    player: u32,
    problem: u32,
    playing: bool,
}

impl Default for Scene {
    fn default() -> Self {
        Self { pad: true, source: true, sound_on_pad: false, player: 1, problem: 0, playing: true }
    }
}

struct Sim {
    state: &'static State,
    cfg: Config,
    scene: Scene,
    looked: Option<Instant>,
    started: Instant,
    /// When (ms), which part, how strong.
    events: Vec<(u64, usize, f32)>,
    next: u64,
    beat: u64,
    random: u32,
    levels: [f32; 4],
}

thread_local! {
    static SIM: RefCell<Option<Sim>> = const { RefCell::new(None) };
}

/// Writes the pixels of both menus at four scales into the folder, as `name@scale widthxheight.argb`.
pub fn menus() -> Result<(), String> {
    use crate::menu::{LINE, draw};
    let menus: [(&str, &[&str]); 3] = [
        ("tray", &["settings", "pause", LINE, "quit"]),
        ("tray_paused", &["settings", "resume", LINE, "quit"]),
        ("window", &["move", "minimize", LINE, "close"]),
    ];
    for (name, rows) in menus {
        for percent in [100, 125, 150, 200] {
            let (layout, pixels) = draw(rows, percent as f32 / 100.0, Some(0));
            let bytes: Vec<u8> = pixels.iter().flat_map(|p| p.to_le_bytes()).collect();
            let file = folder().join(format!("{name}@{percent} {}x{}.argb", layout.width, layout.height));
            std::fs::write(file, bytes).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

pub fn agent() -> Result<(), String> {
    // SAFETY: process-wide setup call.
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let hwnd = tray::create_window(Some(wnd_proc))?;
    let sim = Sim {
        state: State::shared()?,
        cfg: Config::load(),
        scene: Scene::default(),
        looked: None,
        started: Instant::now(),
        events: Vec::new(),
        next: 300,
        beat: 0,
        random: 7,
        levels: [0.0; 4],
    };
    SIM.with(|s| *s.borrow_mut() = Some(sim));
    // SAFETY: standard message loop with a timer.
    unsafe {
        SetTimer(hwnd, 1, 10, None);
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            DispatchMessageW(&msg);
        }
    }
    crate::menu::finish();
    Ok(())
}

fn with_sim(f: impl FnOnce(&mut Sim)) {
    SIM.with(|s| {
        if let Ok(mut s) = s.try_borrow_mut()
            && let Some(s) = s.as_mut()
        {
            f(s);
        }
    });
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_TIMER => with_sim(Sim::step),
        WM_AGENT_RELOAD => with_sim(|s| s.cfg = Config::load()),
        WM_AGENT_TRY => with_sim(|s| s.play(wparam)),
        // SAFETY: ends this thread's message loop.
        WM_AGENT_QUIT => unsafe { PostQuitMessage(0) },
        tray::WM_TRAY => tray::menu(hwnd, !Config::load().enabled, wparam),
        tray::WM_CHOSEN => match tray::chosen(wparam) {
            Some(tray::Choice::TogglePause) => with_sim(|s| {
                s.cfg.enabled = !s.cfg.enabled;
                let _ = s.cfg.save();
            }),
            // SAFETY: as above.
            Some(tray::Choice::Quit) => unsafe { PostQuitMessage(0) },
            _ => {}
        },
        // SAFETY: default handling.
        _ => return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
    0
}

impl Sim {
    fn chance(&mut self) -> f32 {
        self.random ^= self.random << 13;
        self.random ^= self.random >> 17;
        self.random ^= self.random << 5;
        (self.random % 1000) as f32 / 1000.0
    }

    fn step(&mut self) {
        if self.looked.is_none_or(|t| t.elapsed() > Duration::from_millis(200)) {
            self.looked = Some(Instant::now());
            let text = std::fs::read_to_string(folder().join("scene.json")).unwrap_or_default();
            self.scene = serde_json::from_str(&text).unwrap_or_default();
            let (s, scene) = (self.state, &self.scene);
            s.pad.store(scene.pad as u32, Relaxed);
            s.source.store(scene.source as u32, Relaxed);
            s.sound_on_pad.store(scene.sound_on_pad as u32, Relaxed);
            s.player.store(if self.cfg.mode == Mode::Music { scene.player } else { 0 }, Relaxed);
            s.problem.store(scene.problem, Relaxed);
        }
        let now = self.started.elapsed().as_millis() as u64;
        let felt = self.cfg.enabled && self.scene.pad && !self.scene.sound_on_pad;
        if !(felt && self.scene.source && self.scene.playing) {
            self.next = now + 300;
        }
        while now >= self.next {
            self.score();
        }
        self.levels = self.levels.map(|l| l * 0.8);
        let part = |percent: u32| percent as f32 / 100.0;
        let (c, m) = (&self.cfg, &self.cfg.music);
        let mix = match c.mode {
            Mode::Game => [part(c.hits), part(c.rumble), part(c.detail), 0.0],
            Mode::Music => [part(m.kicks), part(m.snares), part(m.bass), part(m.melody)],
        };
        let levels = &mut self.levels;
        self.events.retain(|&(at, i, l)| {
            if now >= at && felt {
                levels[i] = levels[i].max(l * mix[i]);
            }
            now < at
        });
        // What the strings should look like, so without what they do for quiet parts.
        let levels = self.levels.map(|l| l.powf(1.0 / crate::strings::QUIET));
        self.state.set_levels(if felt { levels } else { [0.0; 4] });
    }

    /// The next moment of a pretend song or fight.
    fn score(&mut self) {
        let t = self.next;
        if self.cfg.mode == Mode::Music {
            let n = self.beat % 32;
            self.beat += 1;
            if n.is_multiple_of(4) {
                self.events.push((t, 0, 1.0));
            }
            if n % 8 == 4 {
                self.events.push((t, 1, 0.9));
            }
            if n % 2 == 1 {
                self.events.push((t, 1, 0.28));
            }
            if [0, 3, 6, 10, 11, 14].contains(&(n % 16)) {
                self.events.push((t, 2, 0.8));
            }
            if (2..7).contains(&(n % 8)) {
                let l = 0.5 + 0.3 * self.chance();
                self.events.push((t, 3, l));
            }
            self.next += 136;
            return;
        }
        let r = self.chance();
        if r < 0.5 {
            self.events.extend([(t, 0, 1.0), (t + 40, 1, 0.5)]);
            self.next += 260 + (self.chance() * 520.0) as u64;
        } else if r < 0.62 {
            self.events.push((t, 0, 0.9));
            self.events.extend((0..12).map(|n| (t + 70 + n * 120, 1, 1.0 - n as f32 / 13.0)));
            self.next += 900 + (self.chance() * 500.0) as u64;
        } else {
            for n in 0..16 {
                let l = self.chance();
                self.events.push((t + n * 62, 2, l));
            }
            self.next += 420 + (self.chance() * 500.0) as u64;
        }
    }

    fn play(&mut self, index: usize) {
        let t = self.started.elapsed().as_millis() as u64;
        let part = match (self.cfg.mode, index) {
            (Mode::Game, 0 | 3) => 0,
            (Mode::Game, i) => i,
            (Mode::Music, i) => [0, 1, 1, 2, 3, 0][i.min(5)],
        };
        self.events.extend((0..8).map(|n| (t + n * 90, part, 1.0 - n as f32 / 9.0)));
    }
}
