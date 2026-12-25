//! Virtual displays: talks to the indirect display driver in windows/driver (SudoVDA protocol).
//! The driver unplugs all displays when it hasn't heard from us for 3 s, so a crash leaves nothing behind.
use super::displays;
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::{Mutex, Once};
use std::time::{Duration, Instant};
use windows::core::{GUID, HSTRING};
use windows::Win32::Devices::DeviceAndDriverInstallation::*;
use windows::Win32::Foundation::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::IO::DeviceIoControl;

const INTERFACE: GUID = GUID::from_u128(0xe5bcc234_1e0c_418a_a0d4_ef8b7501414d);

const fn ioctl(function: u32) -> u32 {
    (0x22 << 16) | (function << 2) // FILE_DEVICE_UNKNOWN, FILE_ANY_ACCESS, METHOD_BUFFERED
}
const ADD: u32 = ioctl(0x800);
const REMOVE: u32 = ioctl(0x801);
const PING: u32 = ioctl(0x888);
const VERSION: u32 = ioctl(0x8ff);

#[repr(C)]
#[derive(Clone, Copy)]
struct AddParams {
    width: u32,
    height: u32,
    refresh: u32,
    guid: GUID,
    name: [u8; 14],
    serial: [u8; 14],
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct AddOut {
    luid_low: u32,
    luid_high: i32,
    target: u32,
}

struct Device(HANDLE);
unsafe impl Send for Device {}

impl Drop for Device {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

impl Device {
    fn open() -> Result<Device, String> {
        let path = interface_path().ok_or("The Extendo display driver is not installed")?;
        let h = unsafe {
            CreateFileW(&HSTRING::from(path), (GENERIC_READ | GENERIC_WRITE).0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, None)
        }
        .map_err(|e| format!("The display driver is not responding ({})", e.message()))?;
        let d = Device(h);
        let mut v = [0u8; 4];
        d.call(VERSION, &(), &mut v).map_err(|e| format!("The display driver is not responding ({e})"))?;
        if v[0] != 0 || v[1] != 2 {
            return Err(format!("Unsupported display driver version {}.{}.{}", v[0], v[1], v[2]));
        }
        Ok(d)
    }

    fn call<I, O>(&self, code: u32, input: &I, output: &mut O) -> Result<(), String> {
        let mut n = 0;
        let (isz, osz) = (size_of::<I>() as u32, size_of::<O>() as u32);
        unsafe {
            DeviceIoControl(
                self.0,
                code,
                (isz > 0).then_some((&raw const *input).cast::<c_void>()),
                isz,
                (osz > 0).then_some((&raw mut *output).cast::<c_void>()),
                osz,
                Some(&mut n),
                None,
            )
        }
        .map_err(|e| e.message().to_string())
    }
}

fn interface_path() -> Option<String> {
    unsafe {
        let mut n = 0;
        if CM_Get_Device_Interface_List_SizeW(&mut n, &INTERFACE, None, CM_GET_DEVICE_INTERFACE_LIST_PRESENT) != CR_SUCCESS || n < 2 {
            return None;
        }
        let mut buf = vec![0u16; n as usize];
        if CM_Get_Device_Interface_ListW(&INTERFACE, None, &mut buf, CM_GET_DEVICE_INTERFACE_LIST_PRESENT) != CR_SUCCESS {
            return None;
        }
        let s = super::from_wide(&buf);
        (!s.is_empty()).then_some(s)
    }
}

#[derive(Clone)]
struct Display {
    params: AddParams,
    luid: (u32, i32),
    target: u32,
}

struct State {
    device: Option<Device>,
    displays: BTreeMap<u32, Display>,
    next: u32,
}

static STATE: Mutex<State> = Mutex::new(State { device: None, displays: BTreeMap::new(), next: 1 });

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

impl State {
    fn device(&mut self) -> Result<&Device, String> {
        if self.device.is_none() {
            self.device = Some(Device::open()?);
        }
        Ok(self.device.as_ref().unwrap())
    }

    /// Plug in (or find) a display. The driver returns the existing one for a known GUID.
    fn add(&mut self, p: &AddParams) -> Result<AddOut, String> {
        for last in [false, true] {
            let mut out = AddOut::default();
            match self.device()?.call(ADD, p, &mut out) {
                Ok(()) => return Ok(out),
                Err(e) if last => return Err(format!("The display driver refused: {e}")),
                // The driver may have been restarted or updated; reopen it once.
                Err(_) => self.device = None,
            }
        }
        unreachable!()
    }
}

pub fn vd_available() -> bool {
    let mut s = state();
    if s.device.is_none() {
        s.device = Device::open().ok();
    }
    s.device.is_some() && interface_path().is_some()
}

/// Id of the virtual display plugged into this adapter port, if it is one of ours.
pub fn id_of(luid: (u32, i32), target: u32) -> Option<u32> {
    // Ports are only 256+n inside the driver's own adapter, so both have to match.
    state().displays.iter().find(|(_, d)| d.luid == luid && d.target == target).map(|(id, _)| *id)
}

fn start_heartbeat() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        std::thread::spawn(|| loop {
            std::thread::sleep(Duration::from_millis(700));
            let mut s = state();
            if s.displays.is_empty() {
                continue;
            }
            let ok = s.device().and_then(|d| d.call(PING, &(), &mut ()));
            if ok.is_err() {
                s.device = None;
            }
        });
    });
}

fn ascii<const N: usize>(s: &str) -> [u8; N] {
    let mut out = [0; N];
    // EDID text fields hold 13 printable ASCII characters.
    let text: String = s.chars().filter(|c| (' '..='~').contains(c)).take(N - 1).collect();
    let text = if text.trim().is_empty() { "Extendo" } else { text.trim() };
    out[..text.len()].copy_from_slice(text.as_bytes());
    out
}

pub fn vd_create(name: &str, serial: u32, w: u32, h: u32, refresh: u32, _hidpi: bool) -> Result<u32, String> {
    // The GUID also becomes the monitor's EDID serial, so Windows remembers where each display was.
    let guid = GUID::from_values(0xe7d0_0000 | (serial & 0xffff), 0x0e7e, 0x4d0a, *b"\x9e\x01extend");
    let params = AddParams { width: w, height: h, refresh, guid, name: ascii(name), serial: ascii(&format!("EXT{serial}")) };
    let (id, out) = {
        let mut s = state();
        // Leftovers of an earlier run would keep their old size.
        let _ = s.device()?.call(REMOVE, &guid, &mut ());
        let out = s.add(&params)?;
        let id = 0x8000_0000 | s.next;
        s.next += 1;
        s.displays.insert(id, Display { params, luid: (out.luid_low, out.luid_high), target: out.target });
        (id, out)
    };
    start_heartbeat();
    tracing::info!(id, target = out.target, w, h, "virtual display plugged in");
    if let Err(e) = activate(id, w, h, refresh) {
        vd_destroy(id);
        return Err(e);
    }
    Ok(id)
}

/// Wait until the new monitor is part of the desktop and runs at the wanted size.
fn activate(id: u32, w: u32, h: u32, hz: u32) -> Result<(), String> {
    let start = Instant::now();
    let mut extended = false;
    let mut last = String::from("Windows did not activate the new display");
    while start.elapsed() < Duration::from_secs(12) {
        match displays::find(id) {
            Some(m) if !m.cloned => {
                if (m.w, m.h) == (w, h) && (m.hz - hz as f64).abs() < 2.0 {
                    return Ok(());
                }
                if let Err(e) = displays::set_mode(&m.gdi, w, h, hz) {
                    last = e;
                }
            }
            // Disconnected or duplicating another screen: that's what Windows remembered or defaulted to.
            _ if !extended && start.elapsed() > Duration::from_millis(1500) => {
                displays::extend_desktop();
                extended = true;
            }
            _ => {}
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    // A wrong size still beats no display at all.
    match displays::find(id) {
        Some(m) if !m.cloned => {
            tracing::warn!(id, want_w = w, want_h = h, w = m.w, h = m.h, error = %last, "display runs at another size");
            Ok(())
        }
        _ => Err(last),
    }
}

/// Sizes are fixed when a display is plugged in, except for ones Windows already offers.
pub fn vd_apply(id: u32, w: u32, h: u32, refresh: u32, _hidpi: bool) -> bool {
    let same = state().displays.get(&id).is_some_and(|d| (d.params.width, d.params.height, d.params.refresh) == (w, h, refresh));
    same && activate(id, w, h, refresh).is_ok()
}

/// Plug the display back in if the driver dropped it (after sleep, or a driver restart).
/// False if that isn't possible.
pub fn vd_keep(id: u32) -> bool {
    let mut s = state();
    let Some(d) = s.displays.get(&id).cloned() else { return false };
    match s.add(&d.params) {
        Ok(o) => {
            let (luid, target) = ((o.luid_low, o.luid_high), o.target);
            if (luid, target) != (d.luid, d.target) {
                tracing::info!(id, target, "virtual display plugged back in");
            }
            s.displays.insert(id, Display { luid, target, ..d });
            true
        }
        Err(e) => {
            tracing::warn!(id, error = %e, "virtual display is gone");
            false
        }
    }
}

pub fn vd_destroy(id: u32) {
    let mut s = state();
    if let Some(d) = s.displays.remove(&id) {
        if let Err(e) = s.device().and_then(|dev| dev.call(REMOVE, &d.params.guid, &mut ())) {
            tracing::warn!(id, error = %e, "could not unplug virtual display");
        }
    }
}

pub fn vd_destroy_all() {
    let ids: Vec<u32> = state().displays.keys().copied().collect();
    ids.into_iter().for_each(vd_destroy);
}

/// Forget the driver connection, so it can be replaced.
pub fn disconnect() {
    vd_destroy_all();
    state().device = None;
}
