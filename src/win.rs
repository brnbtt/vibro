//! Small Win32 helpers, finding the game, and how the settings window talks to the agent.

use std::collections::HashMap;
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::OnceLock;
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND, INVALID_HANDLE_VALUE, LPARAM, RECT,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Threading::{
    CreateMutexW, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    QueryFullProcessImageNameW, WaitForSingleObject,
};
use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowW, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible, MB_ICONERROR, MessageBoxW,
    PostMessageW, RegisterWindowMessageW, SPI_GETWORKAREA, SW_RESTORE, SetForegroundWindow, ShowWindow,
    SystemParametersInfoW, WM_APP,
};
use windows_sys::core::BOOL;

use crate::paths::{APP, SCOPE};

/// Window class of the agent's hidden window (also its tray icon's owner).
pub const AGENT_CLASS: &str = if cfg!(feature = "demo") { "vibro.demo.agent" } else { "vibro.agent" };
/// Settings changed: re-read `config.json`.
pub const WM_AGENT_RELOAD: u32 = WM_APP + 10;
/// Exit (uninstall, update).
pub const WM_AGENT_QUIT: u32 = WM_APP + 11;
/// Play the "try it" sound in wParam.
pub const WM_AGENT_TRY: u32 = WM_APP + 12;

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn error_box(text: &str) {
    unsafe {
        MessageBoxW(null_mut(), wide(text).as_ptr(), wide(APP).as_ptr(), MB_ICONERROR);
    }
}

/// Opts out of legacy injection (global window hooks, AppInit DLLs). Overlays like RivaTuner /
/// MSI Afterburner use these to draw FPS counters into anything that renders with the GPU,
/// which is wrong for a small utility window. Must run before any window is created.
pub fn block_overlay_injection() {
    use windows_sys::Win32::System::Threading::{ProcessExtensionPointDisablePolicy, SetProcessMitigationPolicy};
    const DISABLE_EXTENSION_POINTS: u32 = 1;
    unsafe {
        SetProcessMitigationPolicy(
            ProcessExtensionPointDisablePolicy,
            &DISABLE_EXTENSION_POINTS as *const u32 as *const _,
            std::mem::size_of::<u32>(),
        );
    }
}

/// The window eframe made for us.
#[derive(Clone, Copy)]
pub struct Window(pub HWND);

impl Window {
    pub fn of(frame: &eframe::Frame) -> Option<Self> {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        match frame.window_handle().ok()?.as_raw() {
            RawWindowHandle::Win32(h) => Some(Self(h.hwnd.get() as HWND)),
            _ => None,
        }
    }
}

/// Dark, with round corners and a hairline border (Windows 11; ignored on older versions).
pub fn style_window(hwnd: HWND, fill: u8, border: u8) {
    use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
    const DARK_MODE: u32 = 20;
    const CORNERS: u32 = 33;
    const BORDER_COLOR: u32 = 34;
    const CAPTION_COLOR: u32 = 35;
    let rgb = |g: u8| g as u32 | (g as u32) << 8 | (g as u32) << 16;
    let set = |attr: u32, value: u32| unsafe {
        DwmSetWindowAttribute(hwnd, attr, &value as *const u32 as *const _, 4);
    };
    set(DARK_MODE, 1);
    set(CORNERS, 2);
    set(BORDER_COLOR, rgb(border));
    set(CAPTION_COLOR, rgb(fill));
}
// ---------------------------------------------------------------------------------------------
// The game
// ---------------------------------------------------------------------------------------------

/// Path of Exile's process: the one with a window, or the launcher that started it, since
/// listening to a process includes everything it started.
pub fn find_game() -> Option<u32> {
    let games = processes(|name| name.starts_with("pathofexile")); // PathOfExile.exe, PathOfExileSteam.exe, ...
    if games.is_empty() {
        return None;
    }
    unsafe extern "system" fn each(hwnd: HWND, data: LPARAM) -> BOOL {
        // SAFETY: `data` is the tuple passed to EnumWindows below.
        let (games, found) = unsafe { &mut *(data as *mut (&HashMap<u32, Process>, Option<u32>)) };
        let mut pid = 0;
        // SAFETY: read-only queries on a window handle.
        let visible = unsafe {
            GetWindowThreadProcessId(hwnd, &mut pid);
            IsWindowVisible(hwnd) != 0
        };
        if visible && games.contains_key(&pid) {
            *found = Some(pid);
        }
        found.is_none() as BOOL
    }
    let mut search = (&games, None);
    // SAFETY: `search` outlives the call.
    unsafe { EnumWindows(Some(each), &raw mut search as LPARAM) };
    Some(root(&games, search.1?))
}

pub struct Process {
    pub parent: u32,
    /// Of its exe, in lowercase.
    pub name: String,
}

/// The one of `processes` that started `pid`, or started what started it.
pub fn root(processes: &HashMap<u32, Process>, mut pid: u32) -> u32 {
    for _ in 0..processes.len() {
        match processes.get(&pid) {
            Some(p) if processes.contains_key(&p.parent) => pid = p.parent,
            _ => break,
        }
    }
    pid
}

/// Running processes, chosen by the name of their exe in lowercase.
pub fn processes(chosen: impl Fn(&str) -> bool) -> HashMap<u32, Process> {
    let mut out = HashMap::new();
    // SAFETY: documented snapshot walk with a correctly sized entry; the handle is closed.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return out;
        }
        let mut e: PROCESSENTRY32W = std::mem::zeroed();
        e.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut more = Process32FirstW(snapshot, &mut e);
        while more != 0 {
            let len = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
            let name = String::from_utf16_lossy(&e.szExeFile[..len]).to_lowercase();
            if chosen(&name) {
                out.insert(e.th32ProcessID, Process { parent: e.th32ParentProcessID, name });
            }
            more = Process32NextW(snapshot, &mut e);
        }
        CloseHandle(snapshot);
    }
    out
}

// ---------------------------------------------------------------------------------------------
// The background agent
// ---------------------------------------------------------------------------------------------

fn agent_window() -> HWND {
    unsafe { FindWindowW(wide(AGENT_CLASS).as_ptr(), null()) }
}

pub fn agent_running() -> bool {
    !agent_window().is_null()
}

fn post_agent(msg: u32, wparam: usize) {
    let hwnd = agent_window();
    if !hwnd.is_null() {
        unsafe { PostMessageW(hwnd, msg, wparam, 0) };
    }
}

/// Tells a running agent to pick up new settings.
pub fn reload_agent() {
    post_agent(WM_AGENT_RELOAD, 0);
}

/// Has the agent play one of the "try it" sounds.
pub fn try_sound(index: usize) {
    post_agent(WM_AGENT_TRY, index);
}

/// Asks the agent to exit and waits until its process is gone (so its exe can be replaced).
pub fn stop_agent() {
    let hwnd = agent_window();
    if hwnd.is_null() {
        return;
    }
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        let process = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        PostMessageW(hwnd, WM_AGENT_QUIT, 0, 0);
        if !process.is_null() {
            WaitForSingleObject(process, 3000);
            CloseHandle(process);
        } else {
            for _ in 0..30 {
                if !agent_running() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

pub fn start_agent(exe: &Path) -> std::io::Result<()> {
    use std::process::{Command, Stdio};
    // Null stdio: the agent outlives us and mustn't hold on to our parent's pipes.
    Command::new(exe)
        .arg("agent")
        .current_dir(std::env::temp_dir())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
}

// ---------------------------------------------------------------------------------------------
// One of each at a time
// ---------------------------------------------------------------------------------------------

pub struct SingleInstance(HANDLE);

impl SingleInstance {
    /// `None` when another process already holds `role` ("agent" or "settings").
    pub fn acquire(role: &str) -> Option<Self> {
        unsafe {
            let h = CreateMutexW(null(), 0, wide(&format!("Local\\{SCOPE}.{role}")).as_ptr());
            if h.is_null() {
                return None;
            }
            if GetLastError() == ERROR_ALREADY_EXISTS {
                CloseHandle(h);
                return None;
            }
            Some(Self(h))
        }
    }
}

impl Drop for SingleInstance {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

/// Where a window of this size has to go to be in the middle of the screen. eframe can do that too, but gets
/// it wrong on screens that aren't at 100%.
pub fn centered(size: [f32; 2]) -> [f32; 2] {
    // SAFETY: plain calls with a valid out-pointer.
    let (area, scale) = unsafe {
        let mut area: RECT = std::mem::zeroed();
        SystemParametersInfoW(SPI_GETWORKAREA, 0, (&raw mut area).cast(), 0);
        (area, GetDpiForSystem().max(96) as f32 / 96.0)
    };
    let middle =
        |from: i32, to: i32, size: f32| from as f32 / scale + ((to - from) as f32 / scale - size).max(0.0) / 2.0;
    [middle(area.left, area.right, size[0]), middle(area.top, area.bottom, size[1])]
}

/// Asks an open settings window to ask whether to uninstall.
pub fn ask_message() -> u32 {
    static MESSAGE: OnceLock<u32> = OnceLock::new();
    // SAFETY: a valid name.
    *MESSAGE.get_or_init(|| unsafe { RegisterWindowMessageW(wide(&format!("{SCOPE}.uninstall")).as_ptr()) })
}

/// Brings the already open settings window to the front, and maybe asks whether to uninstall.
pub fn focus_settings(ask_to_uninstall: bool) {
    unsafe extern "system" fn each(hwnd: HWND, found: LPARAM) -> BOOL {
        let mut title = [0u16; 32];
        let n = unsafe { GetWindowTextW(hwnd, title.as_mut_ptr(), title.len() as i32) }.max(0) as usize;
        if String::from_utf16_lossy(&title[..n]) == APP && owned_by_us(hwnd) {
            unsafe { *(found as *mut HWND) = hwnd };
            return 0;
        }
        1
    }
    let mut found: HWND = null_mut();
    unsafe {
        EnumWindows(Some(each), &mut found as *mut HWND as LPARAM);
        if !found.is_null() {
            ShowWindow(found, SW_RESTORE);
            SetForegroundWindow(found);
            if ask_to_uninstall {
                PostMessageW(found, ask_message(), 0, 0);
            }
        }
    }
}
/// Whether `hwnd` belongs to a process running an exe with our name.
fn owned_by_us(hwnd: HWND) -> bool {
    let ours = std::env::current_exe().ok().and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()));
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return false;
        }
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len) != 0;
        CloseHandle(process);
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        let name = Path::new(&path).file_name().map(|n| n.to_string_lossy().to_lowercase());
        ok && name.is_some() && name == ours
    }
}
