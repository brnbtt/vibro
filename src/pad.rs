//! The controller's ordinary USB connection, next to its audio one.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::windows::io::AsRawHandle;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, SP_DEVICE_INTERFACE_DATA, SP_DEVICE_INTERFACE_DETAIL_DATA_W,
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW,
};
use windows_sys::Win32::Devices::HumanInterfaceDevice::{
    HIDP_STATUS_SUCCESS, HidD_FreePreparsedData, HidD_GetHidGuid, HidD_GetPreparsedData, HidP_GetCaps,
};

/// Sony's DualSense and DualSense Edge.
const MODELS: [&str; 2] = ["vid_054c&pid_0ce6", "vid_054c&pid_0df2"];

pub struct Pad {
    pub file: File,
    /// Report sizes in bytes; they differ between models.
    #[allow(dead_code)] // examples/padtest.rs
    pub input_len: usize,
    output_len: usize,
}

impl Pad {
    /// Opens the first DualSense connected with USB. Shared, so games and Steam keep using it.
    pub fn open() -> Option<Self> {
        hid_paths()
            .into_iter()
            .filter(|p| MODELS.iter().any(|m| p.contains(m)))
            .find_map(|p| Self::from_file(OpenOptions::new().read(true).write(true).open(p).ok()?))
    }

    fn from_file(file: File) -> Option<Self> {
        // SAFETY: valid handle and out-pointers; the parsed data is freed.
        unsafe {
            let (mut parsed, mut caps) = (0, std::mem::zeroed());
            if !HidD_GetPreparsedData(file.as_raw_handle(), &mut parsed) {
                return None;
            }
            let status = HidP_GetCaps(parsed, &mut caps);
            HidD_FreePreparsedData(parsed);
            let (input_len, output_len) = (caps.InputReportByteLength as usize, caps.OutputReportByteLength as usize);
            (status == HIDP_STATUS_SUCCESS && output_len >= 48).then_some(Self { file, input_len, output_len })
        }
    }

    /// Ends old-style rumble mode, which mutes the audio-driven haptics. Any app can switch it on by
    /// sending ordinary rumble. Lights and triggers are left alone.
    pub fn use_full_haptics(&mut self) -> io::Result<()> {
        self.send(0x01)
    }

    /// Sends an output report with only the first flags byte set: 1 = full haptics, 3 = old-style rumble.
    pub fn send(&mut self, flags: u8) -> io::Result<()> {
        let mut report = vec![0u8; self.output_len];
        report[0] = 0x02;
        report[1] = flags;
        self.file.write_all(&report)
    }
}

/// Device paths of every connected HID device, in lowercase.
fn hid_paths() -> Vec<String> {
    let mut paths = Vec::new();
    // SAFETY: the documented SetupAPI enumeration; `detail` is as large as Windows asked for and
    // aligned for the struct at its start.
    unsafe {
        let mut hid = std::mem::zeroed();
        HidD_GetHidGuid(&mut hid);
        let set = SetupDiGetClassDevsW(&hid, null(), null_mut(), DIGCF_PRESENT | DIGCF_DEVICEINTERFACE);
        if set == -1 {
            return paths;
        }
        let mut item: SP_DEVICE_INTERFACE_DATA = std::mem::zeroed();
        item.cbSize = size_of::<SP_DEVICE_INTERFACE_DATA>() as u32;
        for i in 0.. {
            if SetupDiEnumDeviceInterfaces(set, null(), &hid, i, &mut item) == 0 {
                break;
            }
            let mut size = 0;
            SetupDiGetDeviceInterfaceDetailW(set, &item, null_mut(), 0, &mut size, null_mut());
            let mut buffer = vec![0u32; (size as usize).div_ceil(4).max(4)];
            let detail = buffer.as_mut_ptr().cast::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>();
            (*detail).cbSize = size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
            if SetupDiGetDeviceInterfaceDetailW(set, &item, detail, size, null_mut(), null_mut()) != 0 {
                let start = (&raw const (*detail).DevicePath).cast::<u16>();
                let text = std::slice::from_raw_parts(start, (size as usize).saturating_sub(4) / 2);
                let end = text.iter().position(|&c| c == 0).unwrap_or(text.len());
                paths.push(String::from_utf16_lossy(&text[..end]).to_lowercase());
            }
        }
        SetupDiDestroyDeviceInfoList(set);
    }
    paths
}
