//! What the background agent is doing right now, in shared memory so the settings window can show it.

use std::ptr::null;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
use windows_sys::Win32::System::Memory::{CreateFileMappingW, FILE_MAP_ALL_ACCESS, MapViewOfFile, PAGE_READWRITE};
use windows_sys::Win32::System::SystemInformation::GetTickCount;

use crate::paths::SCOPE;
use crate::win::wide;

/// Only atomics, and valid when zeroed (which is how Windows hands out new shared memory).
#[repr(C)]
#[derive(Default)]
pub struct State {
    /// A DualSense is plugged in with USB.
    pub pad: AtomicU32,
    /// What we listen to is there: the game is running, or the PC is playing sound.
    pub source: AtomicU32,
    /// Windows plays its sound through the controller.
    pub sound_on_pad: AtomicU32,
    /// The last audio error (HRESULT), or 0.
    pub problem: AtomicU32,
    /// The music app that's open, as its place in [`crate::volume::PLAYERS`] plus one, or 0.
    pub player: AtomicU32,
    levels: [AtomicU32; 4],
    /// When the settings window last looked, so the agent only checks on things someone sees.
    watched: AtomicU32,
}

impl State {
    /// The one shared by every vibro process. Stays mapped until the process exits.
    pub fn shared() -> Result<&'static State, String> {
        // SAFETY: a fresh or existing block of at least the size of `State`, never unmapped.
        unsafe {
            let size = size_of::<State>();
            let name = wide(&format!("Local\\{SCOPE}.state.2"));
            let h = CreateFileMappingW(INVALID_HANDLE_VALUE, null(), PAGE_READWRITE, 0, size as u32, name.as_ptr());
            if h.is_null() {
                return Err("Couldn't create the shared memory block.".into());
            }
            let view = MapViewOfFile(h, FILE_MAP_ALL_ACCESS, 0, 0, size);
            view.Value.cast::<State>().as_ref().ok_or_else(|| "Couldn't map the shared memory block.".into())
        }
    }

    /// Of the parts of the feel, in the order they're shown.
    pub fn set_levels(&self, levels: [f32; 4]) {
        for (slot, v) in self.levels.iter().zip(levels) {
            slot.store(v.to_bits(), Relaxed);
        }
    }

    pub fn levels(&self) -> [f32; 4] {
        self.levels.each_ref().map(|v| f32::from_bits(v.load(Relaxed)))
    }

    pub fn clear(&self) {
        for v in [&self.pad, &self.source, &self.sound_on_pad, &self.problem, &self.player] {
            v.store(0, Relaxed);
        }
        self.set_levels([0.0; 4]);
    }

    pub fn watch(&self) {
        // SAFETY: no preconditions. Never store 0, which means "never".
        self.watched.store(unsafe { GetTickCount() }.max(1), Relaxed);
    }

    pub fn is_watched(&self) -> bool {
        let at = self.watched.load(Relaxed);
        // SAFETY: no preconditions.
        at != 0 && unsafe { GetTickCount() }.wrapping_sub(at) < 3000
    }
}
