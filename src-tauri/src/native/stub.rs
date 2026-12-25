//! Development backend for systems Extendo doesn't support as a host (e.g. Linux): "displays" only
//! exist in memory and show a moving test picture.
use super::convert::{Nv12, Pointer, SHAPE_COLOR};
use super::h264::Software;
use super::{OnlineDisplay, StreamConfig, StreamSink};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const HIDPI: bool = false;

static DISPLAYS: Mutex<Vec<OnlineDisplay>> = Mutex::new(Vec::new());

pub fn vd_available() -> bool {
    true
}

pub fn vd_create(name: &str, _serial: u32, w: u32, h: u32, refresh: u32, _hidpi: bool) -> Result<u32, String> {
    let mut d = DISPLAYS.lock().unwrap();
    let id = d.iter().map(|d| d.id).max().unwrap_or(0) + 1;
    d.push(OnlineDisplay {
        id,
        width: w,
        height: h,
        pixel_width: w,
        pixel_height: h,
        refresh: refresh as f64,
        builtin: false,
        main: false,
        asleep: false,
        is_virtual: true,
        name: name.into(),
    });
    Ok(id)
}

pub fn vd_apply(_id: u32, _w: u32, _h: u32, _refresh: u32, _hidpi: bool) -> bool {
    false
}

pub fn vd_keep(id: u32) -> bool {
    DISPLAYS.lock().unwrap().iter().any(|d| d.id == id)
}

pub fn vd_destroy(id: u32) {
    DISPLAYS.lock().unwrap().retain(|d| d.id != id);
}

pub fn vd_destroy_all() {
    DISPLAYS.lock().unwrap().clear();
}

pub fn list_displays() -> Vec<OnlineDisplay> {
    DISPLAYS.lock().unwrap().clone()
}

pub fn local_hostname() -> String {
    String::new()
}

pub fn screen_permission() -> bool {
    true
}

pub fn request_screen_permission() -> bool {
    true
}

pub fn open_privacy_settings() {}

pub fn open_path(p: &str) {
    let _ = std::process::Command::new("xdg-open").arg(p).spawn();
}

pub fn login_item_status() -> i32 {
    0
}

pub fn login_item_set(_enabled: bool) -> bool {
    false
}

struct Shared {
    cfg: Mutex<StreamConfig>,
    key: AtomicBool,
    stop: AtomicBool,
}

pub struct NativeStream(Arc<Shared>, Option<std::thread::JoinHandle<()>>);

impl NativeStream {
    pub fn start(_display: u32, cfg: StreamConfig, sink: Box<dyn StreamSink>) -> Option<Self> {
        let s = Arc::new(Shared { cfg: Mutex::new(cfg), key: AtomicBool::new(true), stop: AtomicBool::new(false) });
        let s2 = s.clone();
        let t = std::thread::spawn(move || {
            let start = Instant::now();
            let mut cfg = cfg;
            let mut enc = Software::new(cfg).unwrap();
            let mut pic = Nv12::default();
            let mut ptr = Pointer { visible: true, ..Default::default() };
            ptr.set_shape(SHAPE_COLOR, 64, 64, 256, &[0, 140, 255, 255].repeat(64 * 64));
            sink.notice("");
            while !s2.stop.load(Ordering::Relaxed) {
                let want = *s2.cfg.lock().unwrap();
                if want != cfg {
                    cfg = want;
                    if !enc.update(cfg) {
                        enc = Software::new(cfg).unwrap();
                    }
                }
                let t = start.elapsed();
                pic.resize(cfg.width as usize, cfg.height as usize);
                for (y, row) in pic.y.chunks_exact_mut(cfg.width as usize).enumerate() {
                    row.fill(40 + (y * 120 / cfg.height as usize) as u8);
                }
                ptr.x = (t.as_millis() / 4 % cfg.width as u128) as i32;
                ptr.y = cfg.height as i32 / 2;
                pic.uv.fill(128);
                ptr.draw(&mut pic, cfg.width as usize, cfg.height as usize);
                let t0 = Instant::now();
                match enc.encode(&pic, s2.key.swap(false, Ordering::Relaxed)) {
                    Ok(Some(p)) => sink.frame(&p.data, t.as_micros() as i64, p.key, t0.elapsed().as_micros() as u32),
                    Ok(None) => {}
                    Err(e) => return sink.error(e),
                }
                std::thread::sleep(Duration::from_secs_f32(1.0 / cfg.fps as f32).saturating_sub(t0.elapsed()));
            }
        });
        Some(NativeStream(s, Some(t)))
    }

    pub fn update(&self, cfg: StreamConfig) {
        *self.0.cfg.lock().unwrap() = cfg;
    }

    pub fn force_keyframe(&self) {
        self.0.key.store(true, Ordering::Relaxed);
    }
}

impl Drop for NativeStream {
    fn drop(&mut self) {
        self.0.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.1.take() {
            let _ = t.join();
        }
    }
}
