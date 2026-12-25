//! Display list and modes through the DisplayConfig API.
use super::super::OnlineDisplay;
use super::{from_wide, vdd};
use windows::Win32::Devices::Display::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;

/// One active monitor.
#[derive(Clone, Debug)]
pub struct Monitor {
    /// "\\.\DISPLAY1"
    pub gdi: String,
    pub name: String,
    /// Device path, stable for the same monitor on the same port.
    pub path: String,
    pub luid: (u32, i32),
    pub target: u32,
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    pub hz: f64,
    pub builtin: bool,
    /// Shares its picture with another monitor ("Duplicate these displays").
    pub cloned: bool,
}

impl Monitor {
    pub fn id(&self) -> u32 {
        vdd::id_of(self.luid, self.target).unwrap_or_else(|| {
            // FNV-1a. The top bit is reserved for virtual displays.
            self.path.bytes().fold(0x811c9dc5u32, |h, b| (h ^ b as u32).wrapping_mul(0x01000193)) & 0x7fff_ffff
        })
    }
}

fn header<T>(kind: DISPLAYCONFIG_DEVICE_INFO_TYPE, luid: LUID, id: u32) -> DISPLAYCONFIG_DEVICE_INFO_HEADER {
    DISPLAYCONFIG_DEVICE_INFO_HEADER { r#type: kind, size: size_of::<T>() as u32, adapterId: luid, id }
}

pub fn monitors() -> Vec<Monitor> {
    // The configuration can change between the two calls, so try a few times.
    for _ in 0..5 {
        let (mut np, mut nm) = (0, 0);
        unsafe {
            if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm) != ERROR_SUCCESS {
                break;
            }
            let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); np as usize];
            let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); nm as usize];
            match QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &mut np, paths.as_mut_ptr(), &mut nm, modes.as_mut_ptr(), None) {
                ERROR_SUCCESS => {}
                ERROR_INSUFFICIENT_BUFFER => continue,
                e => {
                    tracing::warn!(code = e.0, "QueryDisplayConfig failed");
                    break;
                }
            }
            paths.truncate(np as usize);
            modes.truncate(nm as usize);
            return read(&paths, &modes);
        }
    }
    gdi_monitors()
}

unsafe fn read(paths: &[DISPLAYCONFIG_PATH_INFO], modes: &[DISPLAYCONFIG_MODE_INFO]) -> Vec<Monitor> {
    let mut out: Vec<Monitor> = Vec::new();
    for p in paths {
        let (s, t) = (&p.sourceInfo, &p.targetInfo);
        let mut src = DISPLAYCONFIG_SOURCE_DEVICE_NAME { header: header::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>(DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, s.adapterId, s.id), ..Default::default() };
        let mut tgt = DISPLAYCONFIG_TARGET_DEVICE_NAME { header: header::<DISPLAYCONFIG_TARGET_DEVICE_NAME>(DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME, t.adapterId, t.id), ..Default::default() };
        if unsafe { DisplayConfigGetDeviceInfo(&mut src.header) } != 0 {
            continue;
        }
        let _ = unsafe { DisplayConfigGetDeviceInfo(&mut tgt.header) };
        let Some(m) = modes.get(unsafe { s.Anonymous.modeInfoIdx } as usize) else { continue };
        if m.infoType != DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE {
            continue;
        }
        let sm = unsafe { m.Anonymous.sourceMode };
        let gdi = from_wide(&src.viewGdiDeviceName);
        let mut cloned = false;
        for o in out.iter_mut().filter(|o| o.gdi == gdi) {
            o.cloned = true;
            cloned = true;
        }
        out.push(Monitor {
            gdi,
            name: from_wide(&tgt.monitorFriendlyDeviceName),
            path: from_wide(&tgt.monitorDevicePath),
            luid: (t.adapterId.LowPart, t.adapterId.HighPart),
            target: t.id,
            x: sm.position.x,
            y: sm.position.y,
            w: sm.width,
            h: sm.height,
            hz: t.refreshRate.Numerator as f64 / t.refreshRate.Denominator.max(1) as f64,
            builtin: matches!(
                t.outputTechnology,
                DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_LVDS | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_UDI_EMBEDDED
            ),
            cloned,
        });
    }
    out
}

/// Sessions without real display hardware (remote desktop, some virtual machines).
fn gdi_monitors() -> Vec<Monitor> {
    unsafe extern "system" fn cb(m: HMONITOR, _: HDC, _: *mut RECT, out: LPARAM) -> windows::core::BOOL {
        let mut i = MONITORINFOEXW::default();
        i.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if unsafe { GetMonitorInfoW(m, &mut i.monitorInfo) }.as_bool() {
            let (r, gdi) = (i.monitorInfo.rcMonitor, from_wide(&i.szDevice));
            unsafe { &mut *(out.0 as *mut Vec<Monitor>) }.push(Monitor {
                path: gdi.clone(),
                gdi,
                name: String::new(),
                luid: (0, 0),
                target: 0,
                x: r.left,
                y: r.top,
                w: (r.right - r.left) as u32,
                h: (r.bottom - r.top) as u32,
                hz: 60.0,
                builtin: false,
                cloned: false,
            });
        }
        true.into()
    }
    let mut out: Vec<Monitor> = Vec::new();
    let _ = unsafe { EnumDisplayMonitors(None, None, Some(cb), LPARAM(&raw mut out as isize)) };
    out
}

pub fn list_displays() -> Vec<OnlineDisplay> {
    let mut seen = std::collections::HashSet::new();
    monitors()
        .into_iter()
        // Duplicated monitors show the same picture; list it once.
        .filter(|m| !m.cloned || seen.insert(m.gdi.clone()))
        .map(|m| OnlineDisplay {
            id: m.id(),
            width: m.w,
            height: m.h,
            pixel_width: m.w,
            pixel_height: m.h,
            refresh: m.hz,
            builtin: m.builtin,
            main: m.x == 0 && m.y == 0,
            asleep: false,
            is_virtual: vdd::id_of(m.luid, m.target).is_some(),
            name: m.name,
        })
        .collect()
}

pub fn find(id: u32) -> Option<Monitor> {
    monitors().into_iter().find(|m| m.id() == id)
}

/// Show a different picture on every monitor.
pub fn extend_desktop() {
    let r = unsafe { SetDisplayConfig(None, None, SDC_APPLY | SDC_TOPOLOGY_EXTEND) };
    tracing::info!(result = r, "asked Windows to extend the desktop");
}

pub fn set_mode(gdi: &str, w: u32, h: u32, hz: u32) -> Result<(), String> {
    let name = windows::core::HSTRING::from(gdi);
    let dm = DEVMODEW {
        dmSize: size_of::<DEVMODEW>() as u16,
        dmPelsWidth: w,
        dmPelsHeight: h,
        dmDisplayFrequency: hz,
        dmFields: DM_PELSWIDTH | DM_PELSHEIGHT | DM_DISPLAYFREQUENCY,
        ..Default::default()
    };
    match unsafe { ChangeDisplaySettingsExW(&name, Some(&dm), None, CDS_UPDATEREGISTRY, None) } {
        DISP_CHANGE_SUCCESSFUL => Ok(()),
        e => Err(format!("Windows refused {w}×{h} at {hz} Hz (code {})", e.0)),
    }
}
