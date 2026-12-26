//! The outside of the settings window. It has no title bar of its own, so moving it, its menu, its icons and
//! its corners are looked after here. Also knows whether anyone can see the window, so it only draws when
//! someone does.

use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use eframe::egui;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, GW_HWNDPREV, GWL_EXSTYLE, GWLP_WNDPROC, GetClientRect, GetForegroundWindow, GetWindow,
    GetWindowLongPtrW, GetWindowRect, HTCAPTION, HTCLIENT, ICON_BIG, ICON_SMALL, IMAGE_ICON, IsIconic, IsWindowVisible,
    LR_SHARED, LoadImageW, PostMessageW, SC_KEYMENU, SC_MINIMIZE, SC_MOVE, SM_CXICON, SM_CXSMICON,
    SPI_GETCLIENTAREAANIMATION, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER, SendMessageW,
    SetWindowLongPtrW, SetWindowPos, SystemParametersInfoW, WM_CLOSE, WM_DPICHANGED, WM_NCCALCSIZE, WM_NCHITTEST,
    WM_NCLBUTTONDBLCLK, WM_NCRBUTTONDOWN, WM_NCRBUTTONUP, WM_SETICON, WM_SETTINGCHANGE, WM_SYSCOMMAND, WNDPROC,
    WS_EX_LAYERED,
};
use windows_sys::core::BOOL;

use crate::state::State;
use crate::{menu, paths, theme, win};

/// Sent by the taskbar when its button is right-clicked with Shift, and by Alt+Space in some programs.
const WM_POPUPSYSTEMMENU: u32 = 0x313;

static BEFORE: AtomicIsize = AtomicIsize::new(0);
static CONTEXT: OnceLock<egui::Context> = OnceLock::new();
/// The top of the window you can move it by, except for what's in it, in pixels.
static GRIP: Mutex<Grip> = Mutex::new(Grip { width: 0, height: 0, except: Vec::new() });
static STILL: AtomicBool = AtomicBool::new(false);
static SEEN: AtomicBool = AtomicBool::new(true);
static DRAWING: AtomicBool = AtomicBool::new(false);
static ASKED: AtomicBool = AtomicBool::new(false);
static SETTINGS_CHANGED: AtomicBool = AtomicBool::new(false);

struct Grip {
    width: i32,
    height: i32,
    except: Vec<[i32; 4]>,
}

/// Animations are off in Windows.
pub fn still() -> bool {
    STILL.load(Relaxed)
}

/// Someone can see the window, as far as we know.
pub fn seen() -> bool {
    SEEN.load(Relaxed)
}

/// The window draws its next picture by itself, so it needn't be woken for changes.
pub fn drawing(on: bool) {
    DRAWING.store(on, Relaxed);
}

/// Another vibro was asked to uninstall (from Windows Settings) while this window was open.
pub fn was_asked_to_uninstall() -> bool {
    ASKED.swap(false, Relaxed)
}

/// The settings on disk changed, by us or from the tray.
pub fn settings_changed() -> bool {
    SETTINGS_CHANGED.swap(false, Relaxed)
}

/// Where the window can be moved by: its top row, but not by what's in there.
pub fn set_grip(size: egui::Vec2, scale: f32, except: impl Iterator<Item = egui::Rect>) {
    let px = |v: f32| (v * scale).round() as i32;
    let mut grip = GRIP.lock().unwrap();
    (grip.width, grip.height) = (px(size.x), px(size.y));
    grip.except.clear();
    grip.except.extend(except.map(|r| [px(r.min.x), px(r.min.y), px(r.max.x), px(r.max.y)]));
}

/// Takes over the outside of the window.
pub fn take_over(window: win::Window, ctx: &egui::Context, state: &'static State) {
    let hwnd = window.0;
    let _ = CONTEXT.set(ctx.clone());
    look_up_animations();
    win::style_window(hwnd, theme::BG.r(), 35);
    // SAFETY: our own window, on its own thread. The old procedure is kept and called for everything else.
    unsafe {
        BEFORE.store(GetWindowLongPtrW(hwnd, GWLP_WNDPROC), Relaxed);
        SetWindowLongPtrW(hwnd, GWLP_WNDPROC, wnd_proc as *const () as isize);
        set_icons(hwnd);
    }
    let (hwnd, ctx) = (hwnd as isize, ctx.clone());
    std::thread::spawn(move || watch(hwnd as HWND, &ctx, state));
}

/// Makes the window this many pixels big.
pub fn resize(window: win::Window, pixels: egui::Vec2) {
    let flags = SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE;
    // SAFETY: our own window.
    unsafe { SetWindowPos(window.0, null_mut(), 0, 0, pixels.x.round() as i32, pixels.y.round() as i32, flags) };
}

/// The icon for the taskbar and Alt+Tab, each drawn for its size.
unsafe fn set_icons(hwnd: HWND) {
    // SAFETY: loads our own icon; shared ones needn't be freed.
    unsafe {
        let dpi = GetDpiForWindow(hwnd);
        for (which, metric) in [(ICON_BIG, SM_CXICON), (ICON_SMALL, SM_CXSMICON)] {
            let size = GetSystemMetricsForDpi(metric, dpi);
            let icon = LoadImageW(GetModuleHandleW(null()), 1 as _, IMAGE_ICON, size, size, LR_SHARED);
            SendMessageW(hwnd, WM_SETICON, which as WPARAM, icon as LPARAM);
        }
    }
}

fn look_up_animations() {
    let mut on: BOOL = 1;
    // SAFETY: a plain query with a valid out-pointer.
    unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&raw mut on).cast(), 0) };
    #[cfg(feature = "demo")]
    if std::env::var_os("VIBRO_DEMO_STILL").is_some() {
        on = 0;
    }
    STILL.store(on == 0, Relaxed);
}

fn wake() {
    if let Some(ctx) = CONTEXT.get() {
        ctx.request_repaint();
    }
}

fn point(lparam: LPARAM) -> (i32, i32) {
    (lparam as i16 as i32, (lparam >> 16) as i16 as i32)
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: the procedure this one replaced.
    let before = || unsafe {
        let proc = std::mem::transmute::<isize, WNDPROC>(BEFORE.load(Relaxed));
        CallWindowProcW(proc, hwnd, msg, wparam, lparam)
    };
    match msg {
        // All of the window is ours to draw.
        WM_NCCALCSIZE if wparam != 0 => 0,
        WM_NCHITTEST => {
            let inside = before();
            if inside == HTCLIENT as LRESULT && on_grip(hwnd, point(lparam)) { HTCAPTION as LRESULT } else { inside }
        }
        // Windows would otherwise wait for its own menu here.
        WM_NCLBUTTONDBLCLK | WM_NCRBUTTONDOWN => 0,
        WM_NCRBUTTONUP => {
            open_menu(hwnd, point(lparam));
            0
        }
        WM_POPUPSYSTEMMENU => {
            open_menu(hwnd, point(lparam));
            0
        }
        WM_SYSCOMMAND if wparam & 0xFFF0 == SC_KEYMENU as usize => {
            if lparam == ' ' as LPARAM {
                let mut at = POINT { x: 0, y: 0 };
                // SAFETY: a valid out-pointer.
                unsafe { ClientToScreen(hwnd, &mut at) };
                open_menu(hwnd, (at.x + 8, at.y + 8));
            }
            0
        }
        WM_SETTINGCHANGE => {
            look_up_animations();
            wake();
            before()
        }
        WM_DPICHANGED => {
            let result = before();
            // SAFETY: our own window.
            unsafe { set_icons(hwnd) };
            result
        }
        _ if msg == win::ask_message() => {
            ASKED.store(true, Relaxed);
            wake();
            0
        }
        // The real mouse isn't where the pretended one is.
        #[cfg(feature = "demo")]
        0x02A3 => 0, // WM_MOUSELEAVE
        _ => before(),
    }
}

fn on_grip(hwnd: HWND, (x, y): (i32, i32)) -> bool {
    let mut at = POINT { x: 0, y: 0 };
    // SAFETY: a valid out-pointer.
    unsafe { ClientToScreen(hwnd, &mut at) };
    let (x, y) = (x - at.x, y - at.y);
    let grip = GRIP.lock().unwrap();
    let inside = |[left, top, right, bottom]: &[i32; 4]| (*left..*right).contains(&x) && (*top..*bottom).contains(&y);
    inside(&[0, 0, grip.width, grip.height]) && !grip.except.iter().any(inside)
}

fn open_menu(hwnd: HWND, at: (i32, i32)) {
    let hwnd = hwnd as isize;
    menu::open(at, &["move", "minimize", menu::LINE, "close"], move |row| {
        // SAFETY: a plain message; nothing happens if the window is gone.
        let send = move |msg, wparam| unsafe { PostMessageW(hwnd as HWND, msg, wparam as WPARAM, 0) };
        match row {
            // Moving would stop at once if the window only came to the front after it started.
            0 => {
                _ = std::thread::spawn(move || {
                    for _ in 0..50 {
                        std::thread::sleep(Duration::from_millis(20));
                        // SAFETY: takes no arguments.
                        if unsafe { GetForegroundWindow() } == hwnd as HWND {
                            break;
                        }
                    }
                    std::thread::sleep(Duration::from_millis(20));
                    send(WM_SYSCOMMAND, SC_MOVE);
                })
            }
            1 => _ = send(WM_SYSCOMMAND, SC_MINIMIZE),
            _ => _ = send(WM_CLOSE, 0),
        }
    });
}

// ---------------------------------------------------------------------------------------------
// Only drawing when someone can see it
// ---------------------------------------------------------------------------------------------

/// Wakes the window when there's something new to see. Runs for as long as the window is open.
fn watch(hwnd: HWND, ctx: &egui::Context, state: &'static State) {
    let look =
        || [&state.pad, &state.source, &state.sound_on_pad, &state.problem, &state.player].map(|v| v.load(Relaxed));
    let on_disk = || std::fs::metadata(paths::config_file()).and_then(|m| m.modified()).ok();
    let mut last = look();
    let mut file: Option<SystemTime> = on_disk();
    let mut slow = Instant::now();
    state.watch();
    loop {
        let was_seen = seen();
        std::thread::sleep(Duration::from_millis(if was_seen { 33 } else { 300 }));
        // SAFETY: read-only questions about windows.
        let is_seen = unsafe { can_be_seen(hwnd) };
        SEEN.store(is_seen, Relaxed);
        if !is_seen {
            continue;
        }
        if !was_seen || slow.elapsed() > Duration::from_secs(1) {
            slow = Instant::now();
            state.watch();
            let now = on_disk();
            if now != file {
                file = now;
                SETTINGS_CHANGED.store(true, Relaxed);
                ctx.request_repaint();
            }
        }
        let now = look();
        let sounding = !DRAWING.load(Relaxed) && state.levels().iter().any(|&l| l > crate::strings::SILENT);
        if !was_seen || now != last || sounding {
            last = now;
            ctx.request_repaint();
        }
    }
}

unsafe fn cloaked(hwnd: HWND) -> bool {
    let mut value = 0u32;
    // SAFETY: a valid out-pointer of the right size.
    unsafe { DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED as u32, (&raw mut value).cast(), 4) == 0 && value != 0 }
}

/// Whether the window is on screen and no other window covers all of it.
unsafe fn can_be_seen(hwnd: HWND) -> bool {
    // SAFETY: read-only questions; windows that are gone by now just answer no.
    unsafe {
        if IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 || cloaked(hwnd) {
            return false;
        }
        let mut ours: RECT = std::mem::zeroed();
        GetWindowRect(hwnd, &mut ours);
        let mut above = GetWindow(hwnd, GW_HWNDPREV);
        // The order can change while we look, so don't go on forever.
        for _ in 0..2000 {
            if above.is_null() {
                break;
            }
            let mut r: RECT = std::mem::zeroed();
            // Its real area, which is all of the window as long as it isn't see-through.
            GetClientRect(above, &mut r);
            let mut at = POINT { x: 0, y: 0 };
            ClientToScreen(above, &mut at);
            let covers =
                at.x <= ours.left && at.y <= ours.top && at.x + r.right >= ours.right && at.y + r.bottom >= ours.bottom;
            if covers
                && IsWindowVisible(above) != 0
                && IsIconic(above) == 0
                && GetWindowLongPtrW(above, GWL_EXSTYLE) as u32 & WS_EX_LAYERED == 0
                && !cloaked(above)
            {
                return false;
            }
            above = GetWindow(above, GW_HWNDPREV);
        }
        true
    }
}
