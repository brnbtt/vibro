//! The background part ("vibro agent"): turns the game's sound into haptics whenever it's running.

use std::cell::RefCell;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, MSG, PostQuitMessage, TranslateMessage, WM_ENDSESSION,
};

use crate::config::Config;
use crate::haptics::Haptics;
use crate::state::State;
use crate::win::{SingleInstance, WM_AGENT_QUIT, WM_AGENT_RELOAD, WM_AGENT_TRY};
use crate::{menu, tray, volume};

struct Agent {
    cfg: Config,
    haptics: Haptics,
    hwnd: HWND,
    tray_shown: bool,
}

thread_local! {
    static AGENT: RefCell<Option<Agent>> = const { RefCell::new(None) };
}

/// Borrow the agent. Returns `None` on re-entrancy (a message arriving while it's busy) instead of panicking.
fn with_agent<R>(f: impl FnOnce(&mut Agent) -> R) -> Option<R> {
    AGENT.with(|cell| cell.try_borrow_mut().ok()?.as_mut().map(f))
}

pub fn run() -> Result<(), String> {
    // SAFETY: process-wide setup call.
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let Some(_instance) = SingleInstance::acquire("agent") else {
        return Ok(()); // already running
    };

    volume::repair_on_panic();
    let cfg = Config::load();
    let haptics = Haptics::start(State::shared()?, cfg.setup(), volume::PLAYERS);
    let hwnd = tray::create_window(Some(wnd_proc))?;
    AGENT.with(|cell| *cell.borrow_mut() = Some(Agent { cfg, haptics, hwnd, tray_shown: false }));
    with_agent(Agent::sync_tray);

    // SAFETY: standard message loop.
    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    if let Some(a) = AGENT.with(|cell| cell.borrow_mut().take()) {
        if a.tray_shown {
            tray::remove(a.hwnd);
        }
        // SAFETY: our own window, on the thread that made it.
        unsafe { DestroyWindow(a.hwnd) };
        // Gives the music app its volume back, so that comes before waiting for the menu.
        drop(a);
    }
    menu::finish();
    Ok(())
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        tray::WM_TRAY => {
            match tray::event(lparam) {
                Some(tray::Click::Primary) => open_settings(),
                Some(tray::Click::Menu) => {
                    tray::menu(hwnd, with_agent(|a| !a.cfg.enabled).unwrap_or(false), wparam);
                }
                None => {}
            }
            0
        }
        tray::WM_CHOSEN => {
            match tray::chosen(wparam) {
                Some(tray::Choice::Settings) => open_settings(),
                Some(tray::Choice::TogglePause) => {
                    with_agent(|a| {
                        a.cfg.enabled = !a.cfg.enabled;
                        let _ = a.cfg.save();
                        a.apply();
                    });
                }
                // SAFETY: ends this thread's message loop.
                Some(tray::Choice::Quit) => unsafe { PostQuitMessage(0) },
                None => {}
            }
            0
        }
        WM_AGENT_RELOAD => {
            with_agent(|a| {
                a.cfg = Config::load();
                a.apply();
            });
            0
        }
        WM_AGENT_TRY => {
            with_agent(|a| a.haptics.play(wparam));
            0
        }
        WM_ENDSESSION if wparam != 0 => {
            // Windows shuts down and won't wait for the message loop, so bring the music app back now.
            drop(AGENT.with(|cell| cell.try_borrow_mut().ok()?.take()));
            0
        }
        WM_AGENT_QUIT => {
            unsafe { PostQuitMessage(0) };
            0
        }
        m if m != 0 && m == tray::taskbar_created() => {
            // Explorer restarted; put the icon back.
            with_agent(|a| {
                a.tray_shown = false;
                a.sync_tray();
            });
            0
        }
        // SAFETY: default handling.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn open_settings() {
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::process::Command::new(exe).arg("settings").spawn();
    }
}

impl Agent {
    /// Applies `self.cfg` (after a reload or a tray toggle).
    fn apply(&mut self) {
        self.haptics.set(self.cfg.setup());
        self.sync_tray();
    }

    fn sync_tray(&mut self) {
        let paused = !self.cfg.enabled;
        match (self.cfg.tray_icon, self.tray_shown) {
            (true, false) => self.tray_shown = tray::add(self.hwnd, paused),
            (true, true) => tray::update(self.hwnd, paused),
            (false, true) => {
                tray::remove(self.hwnd);
                self.tray_shown = false;
            }
            (false, false) => {}
        }
    }
}
