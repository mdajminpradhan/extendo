//! Safe wrappers over the Objective-C bridge (native/bridge.h).
use serde::Deserialize;
use std::ffi::{c_char, c_void, CStr, CString};

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StreamConfig {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_bps: u32,
    pub keyframe_interval_s: u32,
    pub high_profile: bool,
}

type FrameCb = extern "C" fn(*mut c_void, *const u8, usize, i64, bool, u32);
type EventCb = extern "C" fn(*mut c_void, i32, *const c_char);

extern "C" {
    fn ext_vd_create(name: *const c_char, serial: u32, w: u32, h: u32, refresh: u32, hidpi: bool) -> u32;
    fn ext_vd_apply(id: u32, w: u32, h: u32, refresh: u32, hidpi: bool) -> bool;
    fn ext_vd_destroy(id: u32);
    fn ext_vd_destroy_all();
    fn ext_vd_available() -> bool;
    fn ext_list_displays() -> *mut c_char;
    fn ext_local_hostname() -> *mut c_char;
    fn ext_free_string(s: *mut c_char);
    fn ext_screen_permission_preflight() -> bool;
    fn ext_screen_permission_request() -> bool;
    fn ext_open_privacy_settings();
    fn ext_open_path(p: *const c_char);
    fn ext_login_item_status() -> i32;
    fn ext_login_item_set(enabled: bool) -> bool;
    fn ext_stream_start(id: u32, cfg: *const StreamConfig, cb: FrameCb, ev: EventCb, ctx: *mut c_void) -> *mut c_void;
    fn ext_stream_update(s: *mut c_void, cfg: *const StreamConfig);
    fn ext_stream_force_keyframe(s: *mut c_void);
    fn ext_stream_stop(s: *mut c_void);
}

fn take_string(p: *mut c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    let s = unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned();
    unsafe { ext_free_string(p) };
    s
}

pub fn vd_available() -> bool {
    unsafe { ext_vd_available() }
}

pub fn vd_create(name: &str, serial: u32, w: u32, h: u32, refresh: u32, hidpi: bool) -> Option<u32> {
    let name = CString::new(name.replace('\0', "")).ok()?;
    let id = unsafe { ext_vd_create(name.as_ptr(), serial, w, h, refresh, hidpi) };
    (id != 0).then_some(id)
}

pub fn vd_apply(id: u32, w: u32, h: u32, refresh: u32, hidpi: bool) -> bool {
    unsafe { ext_vd_apply(id, w, h, refresh, hidpi) }
}

pub fn vd_destroy(id: u32) {
    unsafe { ext_vd_destroy(id) }
}

pub fn vd_destroy_all() {
    unsafe { ext_vd_destroy_all() }
}

#[derive(Deserialize, Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OnlineDisplay {
    pub id: u32,
    pub width: u32,
    pub height: u32,
    pub pixel_width: u32,
    pub pixel_height: u32,
    pub refresh: f64,
    pub builtin: bool,
    pub main: bool,
    pub asleep: bool,
    #[serde(rename = "virtual")]
    pub is_virtual: bool,
}

pub fn list_displays() -> Vec<OnlineDisplay> {
    let raw = take_string(unsafe { ext_list_displays() });
    serde_json::from_str(&raw).unwrap_or_else(|e| {
        tracing::error!(error = %e, %raw, "could not parse display list");
        Vec::new()
    })
}

pub fn local_hostname() -> String {
    take_string(unsafe { ext_local_hostname() })
}

pub fn screen_permission() -> bool {
    unsafe { ext_screen_permission_preflight() }
}

pub fn request_screen_permission() -> bool {
    unsafe { ext_screen_permission_request() }
}

pub fn open_privacy_settings() {
    unsafe { ext_open_privacy_settings() }
}

pub fn open_path(p: &str) {
    if let Ok(c) = CString::new(p) {
        unsafe { ext_open_path(c.as_ptr()) }
    }
}

pub fn login_item_status() -> i32 {
    unsafe { ext_login_item_status() }
}

pub fn login_item_set(enabled: bool) -> bool {
    unsafe { ext_login_item_set(enabled) }
}

/// Receives encoder output and errors. Called from native threads.
pub trait StreamSink: Send + Sync + 'static {
    fn frame(&self, data: &[u8], pts_us: i64, keyframe: bool, encode_us: u32);
    fn error(&self, msg: String);
}

extern "C" fn on_frame(ctx: *mut c_void, data: *const u8, len: usize, pts_us: i64, key: bool, enc_us: u32) {
    let sink = unsafe { &*(ctx as *const Box<dyn StreamSink>) };
    let bytes = unsafe { std::slice::from_raw_parts(data, len) };
    sink.frame(bytes, pts_us, key, enc_us);
}

extern "C" fn on_event(ctx: *mut c_void, _code: i32, msg: *const c_char) {
    let sink = unsafe { &*(ctx as *const Box<dyn StreamSink>) };
    let m = if msg.is_null() { String::new() } else { unsafe { CStr::from_ptr(msg) }.to_string_lossy().into_owned() };
    sink.error(m);
}

/// A running capture+encode pipeline. Stops on drop.
pub struct NativeStream {
    handle: *mut c_void,
    ctx: *mut Box<dyn StreamSink>,
}

unsafe impl Send for NativeStream {}

impl NativeStream {
    /// Blocking (waits for ScreenCaptureKit); call from a blocking-capable thread.
    pub fn start(display_id: u32, cfg: StreamConfig, sink: Box<dyn StreamSink>) -> Option<Self> {
        let ctx = Box::into_raw(Box::new(sink));
        let handle = unsafe { ext_stream_start(display_id, &cfg, on_frame, on_event, ctx as *mut c_void) };
        if handle.is_null() {
            drop(unsafe { Box::from_raw(ctx) });
            return None;
        }
        Some(NativeStream { handle, ctx })
    }

    pub fn update(&self, cfg: StreamConfig) {
        unsafe { ext_stream_update(self.handle, &cfg) }
    }

    pub fn force_keyframe(&self) {
        unsafe { ext_stream_force_keyframe(self.handle) }
    }
}

impl Drop for NativeStream {
    fn drop(&mut self) {
        unsafe {
            ext_stream_stop(self.handle);
            drop(Box::from_raw(self.ctx));
        }
    }
}
