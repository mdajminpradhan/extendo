//! Platform layer: virtual displays, screen capture and H.264 encoding.
use serde::{Deserialize, Serialize};

#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
pub use mac::*;

#[cfg(windows)]
pub mod windows;
#[cfg(windows)]
pub use self::windows::*;

/// Not a supported host: a moving test picture, so the server and viewer can be developed anywhere.
#[cfg(not(any(windows, target_os = "macos")))]
mod stub;
#[cfg(not(any(windows, target_os = "macos")))]
pub use stub::*;

#[cfg(not(target_os = "macos"))]
#[cfg_attr(not(windows), allow(dead_code))]
pub mod convert;
#[cfg(not(target_os = "macos"))]
#[cfg_attr(not(windows), allow(dead_code))]
pub mod h264;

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

#[derive(Deserialize, Serialize, Clone, Debug)]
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
    /// Monitor model, when the system knows it.
    #[serde(default)]
    pub name: String,
}

/// Receives encoder output and errors. Called from native threads.
pub trait StreamSink: Send + Sync + 'static {
    fn frame(&self, data: &[u8], pts_us: i64, keyframe: bool, encode_us: u32);
    /// The stream has stopped and must be restarted.
    fn error(&self, msg: String);
    /// The stream is fine but there is nothing to show right now ("" = all good again).
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    fn notice(&self, msg: &str);
}
