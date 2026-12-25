//! Windows 10/11 backend.
//! - `vdd`: virtual displays through the bundled indirect display driver
//! - `displays`: display list and modes
//! - `capture`: Desktop Duplication (GPU), or GDI where that isn't possible
//! - `encode`: Media Foundation hardware H.264, or OpenH264 in software
//! - `setup`: driver, certificate and firewall installation (needs administrator rights)
mod capture;
mod displays;
mod encode;
pub mod setup;
mod vdd;

pub use capture::NativeStream;
pub use displays::list_displays;
pub use vdd::{vd_apply, vd_available, vd_create, vd_destroy, vd_destroy_all, vd_keep};

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::System::Registry::*;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

/// Windows has no 2x-backed modes; a display's size is its pixel size.
pub const HIDPI: bool = false;

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

pub fn from_wide(s: &[u16]) -> String {
    let n = s.iter().position(|&c| c == 0).unwrap_or(s.len());
    String::from_utf16_lossy(&s[..n])
}

/// Windows answers mDNS queries for "<computer name>.local" by itself.
pub fn local_hostname() -> String {
    match std::env::var("COMPUTERNAME") {
        Ok(n) if !n.is_empty() => format!("{}.local", n.to_lowercase()),
        _ => String::new(),
    }
}

/// Windows lets every desktop app capture the screen.
pub fn screen_permission() -> bool {
    true
}

pub fn request_screen_permission() -> bool {
    true
}

pub fn open_privacy_settings() {}

pub fn open_path(p: &str) {
    let r = unsafe { ShellExecuteW(None, windows::core::w!("open"), &HSTRING::from(p), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL) };
    if r.0 as usize <= 32 {
        tracing::warn!(path = p, code = r.0 as usize, "could not open");
    }
}

const RUN_KEY: PCWSTR = windows::core::w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const RUN_NAME: PCWSTR = windows::core::w!("Extendo");

/// 1 = starts at login, 0 = doesn't.
pub fn login_item_status() -> i32 {
    unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_NAME, RRF_RT_REG_SZ, None, None, None).is_ok() as i32 }
}

pub fn login_item_set(enabled: bool) -> bool {
    unsafe {
        if !enabled {
            let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_NAME);
            return login_item_status() == 0;
        }
        let Ok(exe) = std::env::current_exe() else { return false };
        let v = wide(&format!("\"{}\" --hidden", exe.display()));
        RegSetKeyValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_NAME, REG_SZ.0, Some(v.as_ptr().cast()), (v.len() * 2) as u32).is_ok()
    }
}
