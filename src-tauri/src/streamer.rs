//! One controller task per display: owns the capture/encode pipeline, fans encoded frames
//! out to all viewers, and runs the adaptive quality loop.
use crate::config::{Degradation, DisplayCfg, DisplayKind};
use crate::native::{NativeStream, StreamConfig, StreamSink};
use crate::state::{lock, App};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, mpsc};
use tracing::{info, warn};

#[derive(Clone)]
pub struct Frame {
    pub data: Arc<[u8]>,
    pub pts_us: i64,
    pub key: bool,
    pub high: bool,
}

#[derive(Clone, Copy, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Screen {
    /// CSS pixels, already oriented (landscape => w > h).
    pub w: u32,
    pub h: u32,
    pub dpr: f32,
}

pub enum Ctrl {
    Join { peer: u64, high: bool, notify: mpsc::UnboundedSender<String>, device_key: String, label: String, screen: Screen },
    Leave { peer: u64 },
    Keyframe,
    PeerNet { peer: u64, bwe_kbps: Option<u32>, loss: Option<f32>, rtt_ms: Option<f32> },
    ViewerStats { peer: u64, stats: Value },
    Screen { peer: u64, screen: Screen },
    MatchRequest { peer: u64 },
    NativeError(String),
    /// Something to tell viewers while there is no picture ("" = the picture is back).
    Notice(String),
    Reconfigure,
    DisplayGone,
    Shutdown,
}

#[derive(Clone)]
pub struct StreamerHandle {
    pub tx: mpsc::UnboundedSender<Ctrl>,
    pub frames: broadcast::Sender<Frame>,
    pub status: Arc<Mutex<StreamStatus>>,
}

#[derive(Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct ViewerInfo {
    pub peer: u64,
    pub label: String,
    pub device_key: String,
    pub screen: Screen,
    pub rtt_ms: Option<f32>,
    pub loss: Option<f32>,
    pub bwe_kbps: Option<u32>,
    pub stats: Value,
    /// Suggested logical size when the viewer's aspect differs from the display.
    pub match_size: Option<(u32, u32)>,
}

#[derive(Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct StreamStatus {
    pub streaming: bool,
    pub error: Option<String>,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub high_profile: bool,
    pub measured_fps: f32,
    pub measured_kbps: u32,
    pub encode_ms: f32,
    pub quality_limitation_reason: String,
    pub viewers: Vec<ViewerInfo>,
}

struct Counters {
    frames: AtomicU64,
    bytes: AtomicU64,
    encode_us: AtomicU64,
}

struct Sink {
    frames: broadcast::Sender<Frame>,
    high: Arc<AtomicBool>,
    counters: Arc<Counters>,
    ctrl: mpsc::UnboundedSender<Ctrl>,
}

impl StreamSink for Sink {
    fn frame(&self, data: &[u8], pts_us: i64, key: bool, encode_us: u32) {
        self.counters.frames.fetch_add(1, Ordering::Relaxed);
        self.counters.bytes.fetch_add(data.len() as u64, Ordering::Relaxed);
        self.counters.encode_us.fetch_add(encode_us as u64, Ordering::Relaxed);
        let _ = self.frames.send(Frame { data: data.into(), pts_us, key, high: self.high.load(Ordering::Relaxed) });
    }

    fn error(&self, msg: String) {
        let _ = self.ctrl.send(Ctrl::NativeError(msg));
    }

    fn notice(&self, msg: &str) {
        let _ = self.ctrl.send(Ctrl::Notice(msg.into()));
    }
}

struct PeerState {
    high: bool,
    notify: mpsc::UnboundedSender<String>,
    info: ViewerInfo,
}

/// Adaptive state. `res_step`/`fps_step` index into the ladders below.
struct Adaptive {
    kbps: u32,
    res_step: usize,
    fps_step: usize,
    clean_since: Instant,
    last_change: Instant,
    /// Since when we've been congested while already at the bitrate floor.
    floor_since: Option<Instant>,
    /// Slowly-rising minimum RTT: the link's normal latency (WiFi power save can make it high).
    base_rtt: Option<f32>,
    congested_ticks: u32,
    reason: &'static str,
}

const RES_LADDER: [f32; 5] = [1.0, 0.85, 0.7, 0.55, 0.4];
const FPS_LADDER: [u32; 5] = [60, 45, 30, 20, 15];

pub fn spawn(app: Arc<App>, id: String) -> StreamerHandle {
    let (tx, rx) = mpsc::unbounded_channel();
    // Small capacity: a slow viewer lags and skips to the next keyframe instead of queueing latency.
    let (frames, _) = broadcast::channel(4);
    let h = StreamerHandle { tx, frames, status: Arc::new(Mutex::new(StreamStatus::default())) };
    let h2 = h.clone();
    tauri::async_runtime::spawn(async move { run(app, id, rx, h2).await });
    h
}

fn even(v: f32) -> u32 {
    ((v.round() as u32) & !1).max(160)
}

fn desired_config(app: &App, d: &DisplayCfg, a: &Adaptive, high: bool) -> StreamConfig {
    let t = d.quality.target();
    let (pw, ph) = app.pixel_size(d);
    let long = pw.max(ph).max(1) as f32;
    let mut scale = t.scale;
    if let Some(l) = t.long_side {
        scale = scale.min(l as f32 / long);
    }
    scale = scale.min(1.0);
    let mut fps = t.fps;
    if d.quality.adaptive {
        scale *= RES_LADDER[a.res_step];
        fps = fps.min(FPS_LADDER[a.fps_step]);
    }
    let kbps = if d.quality.adaptive { a.kbps.min(t.bitrate_kbps) } else { t.bitrate_kbps };
    StreamConfig {
        width: even(pw as f32 * scale),
        height: even(ph as f32 * scale),
        fps: fps.clamp(15, 60),
        bitrate_bps: kbps * 1000,
        keyframe_interval_s: d.quality.keyframe_interval_s,
        high_profile: high,
    }
}

/// Logical size to offer for "Match this device", if the aspect ratio differs by > 2 %.
fn match_suggestion(d: &DisplayCfg, s: &Screen) -> Option<(u32, u32)> {
    if d.kind != DisplayKind::Virtual || s.w == 0 || s.h == 0 {
        return None;
    }
    let da = d.width as f32 / d.height as f32;
    let va = s.w as f32 / s.h as f32;
    if ((va - da) / da).abs() <= 0.02 {
        return None;
    }
    // macOS doubles the pixels itself (HiDPI); elsewhere ask for the device's real pixels.
    let k = if crate::native::HIDPI { 1.0 } else { s.dpr.clamp(1.0, 4.0) };
    let (mut w, mut h) = (s.w as f32 * k, s.h as f32 * k);
    // Stay within the supported sizes without changing the shape.
    let up = (640.0 / w).max(480.0 / h).max(1.0);
    (w, h) = (w * up, h * up);
    let down = (3840.0 / w).min(2400.0 / h).min(1.0);
    (w, h) = (w * down, h * down);
    let size = ((w.round() as u32).clamp(640, 3840) & !1, (h.round() as u32).clamp(480, 2400) & !1);
    (size != (d.width, d.height)).then_some(size)
}

fn send_all(peers: &BTreeMap<u64, PeerState>, msg: &Value) {
    let s = msg.to_string();
    for p in peers.values() {
        let _ = p.notify.send(s.clone());
    }
}

async fn run(app: Arc<App>, id: String, mut rx: mpsc::UnboundedReceiver<Ctrl>, h: StreamerHandle) {
    let mut peers: BTreeMap<u64, PeerState> = BTreeMap::new();
    let mut native: Option<NativeStream> = None;
    let mut native_cg: u32 = 0;
    let mut cur: Option<StreamConfig> = None;
    let high_flag = Arc::new(AtomicBool::new(false));
    let counters = Arc::new(Counters { frames: AtomicU64::new(0), bytes: AtomicU64::new(0), encode_us: AtomicU64::new(0) });
    let mut empty_since = Instant::now();
    let mut retry_at = Instant::now();
    let mut last_err: Option<String> = None;
    let start_kbps = app.display_cfg(&id).map(|d| d.quality.target().bitrate_kbps).unwrap_or(5000);
    let mut ad = Adaptive {
        kbps: start_kbps,
        res_step: 0,
        fps_step: 0,
        clean_since: Instant::now(),
        last_change: Instant::now(),
        floor_since: None,
        base_rtt: None,
        congested_ticks: 0,
        reason: "none",
    };
    let mut tick = tokio::time::interval(Duration::from_millis(500));
    let mut last_measure = Instant::now();
    let mut measured = (0f32, 0u32, 0f32);
    let mut last_display: Option<(u32, u32)> = None;
    let mut notice = String::new();
    let mut shown = String::new(); // status text viewers currently see

    loop {
        tokio::select! {
            msg = rx.recv() => {
                let Some(msg) = msg else { break };
                match msg {
                    Ctrl::Join { peer, high, notify, device_key, label, screen } => {
                        info!(display = %id, peer, high, %label, "viewer joined");
                        let mut info = ViewerInfo { peer, label, device_key: device_key.clone(), screen, ..Default::default() };
                        // Auto-apply a remembered "Match this device" size.
                        if app.general().auto_match_known_devices {
                            if let (Some(m), Some(d)) = (app.remembered(&device_key), app.display_cfg(&id)) {
                                if m.display_id == id && (m.width, m.height) != (d.width, d.height) {
                                    let (app2, id2) = (app.clone(), id.clone());
                                    let (lbl, dk) = (info.label.clone(), device_key.clone());
                                    let r = tokio::task::spawn_blocking(move || app2.match_device(&id2, &dk, &lbl, m.width, m.height)).await;
                                    if let Ok(Err(e)) = r { app.report_error(format!("Auto-match failed: {e}")); }
                                }
                            }
                        }
                        if let Some(d) = app.display_cfg(&id) {
                            info.match_size = match_suggestion(&d, &screen);
                            let _ = notify.send(json!({"type":"display","name":d.name,"width":d.width,"height":d.height}).to_string());
                            let _ = notify.send(json!({"type":"match","available":info.match_size.is_some(),"size":info.match_size}).to_string());
                        }
                        peers.insert(peer, PeerState { high, notify, info });
                        if !shown.is_empty() {
                            if let Some(p) = peers.get(&peer) { let _ = p.notify.send(json!({"type":"status","text":shown}).to_string()); }
                        }
                        if let Some(n) = &native { n.force_keyframe(); }
                    }
                    Ctrl::Notice(t) => notice = t,
                    Ctrl::Leave { peer } => {
                        info!(display = %id, peer, "viewer left");
                        peers.remove(&peer);
                        if peers.is_empty() { empty_since = Instant::now(); }
                    }
                    Ctrl::Keyframe => if let Some(n) = &native { n.force_keyframe(); },
                    Ctrl::PeerNet { peer, bwe_kbps, loss, rtt_ms } => if let Some(p) = peers.get_mut(&peer) {
                        if bwe_kbps.is_some() { p.info.bwe_kbps = bwe_kbps; }
                        if loss.is_some() { p.info.loss = loss; }
                        if rtt_ms.is_some() { p.info.rtt_ms = rtt_ms; }
                    },
                    Ctrl::ViewerStats { peer, stats } => if let Some(p) = peers.get_mut(&peer) { p.info.stats = stats; },
                    Ctrl::Screen { peer, screen } => if let (Some(p), Some(d)) = (peers.get_mut(&peer), app.display_cfg(&id)) {
                        p.info.screen = screen;
                        p.info.match_size = match_suggestion(&d, &screen);
                        let _ = p.notify.send(json!({"type":"match","available":p.info.match_size.is_some(),"size":p.info.match_size}).to_string());
                    },
                    Ctrl::MatchRequest { peer } => if let Some(p) = peers.get(&peer) {
                        if let Some((w, hh)) = p.info.match_size {
                            let (app2, id2, dk, lbl) = (app.clone(), id.clone(), p.info.device_key.clone(), p.info.label.clone());
                            let r = tokio::task::spawn_blocking(move || app2.match_device(&id2, &dk, &lbl, w, hh)).await;
                            match r {
                                Ok(Err(e)) => app.report_error(format!("Match this device failed: {e}")),
                                Err(e) => app.report_error(format!("Match this device failed: {e}")),
                                _ => {}
                            }
                        }
                    },
                    Ctrl::NativeError(e) => {
                        notice.clear();
                        warn!(display = %id, error = %e, "capture error");
                        last_err = Some(e);
                        if let Some(n) = native.take() { let _ = tokio::task::spawn_blocking(move || drop(n)).await; }
                        cur = None;
                        retry_at = Instant::now() + Duration::from_secs(2);
                    }
                    Ctrl::DisplayGone => {
                        if let Some(n) = native.take() { let _ = tokio::task::spawn_blocking(move || drop(n)).await; }
                        cur = None;
                    }
                    Ctrl::Reconfigure => {}
                    Ctrl::Shutdown => {
                        send_all(&peers, &json!({"type":"bye","reason":"Display removed"}));
                        if let Some(n) = native.take() { let _ = tokio::task::spawn_blocking(move || drop(n)).await; }
                        break;
                    }
                }
            }
            _ = tick.tick() => {}
        }

        // ---- reconcile (runs after every message and every 500 ms) ----
        let Some(d) = app.display_cfg(&id) else { break };
        let cg = app.cg_id(&id);

        // Display size changed (e.g. Match this device): tell viewers, refresh match offers.
        if last_display != Some((d.width, d.height)) {
            if last_display.is_some() {
                send_all(&peers, &json!({"type":"display","name":d.name,"width":d.width,"height":d.height}));
                for p in peers.values_mut() {
                    p.info.match_size = match_suggestion(&d, &p.info.screen);
                    let _ = p.notify.send(json!({"type":"match","available":p.info.match_size.is_some(),"size":p.info.match_size}).to_string());
                }
            }
            last_display = Some((d.width, d.height));
        }

        let want = d.enabled && !peers.is_empty() && cg.is_some();
        // Restart if the display was recreated under us.
        if native.is_some() && cg != Some(native_cg) {
            if let Some(n) = native.take() { let _ = tokio::task::spawn_blocking(move || drop(n)).await; }
            cur = None;
        }
        if !want && native.is_some() && (!d.enabled || cg.is_none() || empty_since.elapsed() > Duration::from_secs(3)) {
            info!(display = %id, "stopping capture");
            if let Some(n) = native.take() { let _ = tokio::task::spawn_blocking(move || drop(n)).await; }
            cur = None;
        }

        let high = !peers.is_empty() && peers.values().all(|p| p.high);
        if d.quality.adaptive && !peers.is_empty() {
            adapt(&mut ad, &d, &peers);
        } else {
            ad.kbps = d.quality.target().bitrate_kbps;
            ad.res_step = 0;
            ad.fps_step = 0;
            ad.reason = "none";
        }
        let want_cfg = desired_config(&app, &d, &ad, high);

        if want && native.is_none() && Instant::now() >= retry_at {
            if !crate::native::screen_permission() {
                last_err = Some("Screen Recording permission is not granted".into());
                retry_at = Instant::now() + Duration::from_secs(3);
            } else {
                let cgid = cg.unwrap();
                high_flag.store(want_cfg.high_profile, Ordering::Relaxed);
                let sink = Sink { frames: h.frames.clone(), high: high_flag.clone(), counters: counters.clone(), ctrl: h.tx.clone() };
                info!(display = %id, cg = cgid, w = want_cfg.width, h = want_cfg.height, fps = want_cfg.fps, kbps = want_cfg.bitrate_bps / 1000, "starting capture");
                let res = tokio::task::spawn_blocking(move || NativeStream::start(cgid, want_cfg, Box::new(sink))).await;
                match res {
                    Ok(Some(n)) => {
                        n.force_keyframe();
                        native = Some(n);
                        native_cg = cgid;
                        cur = Some(want_cfg);
                        last_err = None;
                    }
                    _ => {
                        // The error text arrives as Ctrl::NativeError.
                        retry_at = Instant::now() + Duration::from_secs(2);
                    }
                }
            }
        } else if let (Some(n), Some(c)) = (&native, cur) {
            if c != want_cfg {
                if c.high_profile != want_cfg.high_profile { high_flag.store(want_cfg.high_profile, Ordering::Relaxed); }
                n.update(want_cfg);
                if (c.width, c.height, c.high_profile) != (want_cfg.width, want_cfg.height, want_cfg.high_profile) {
                    n.force_keyframe();
                }
                cur = Some(want_cfg);
            }
        }

        // ---- tell viewers why there is no picture ----
        let text = if !d.enabled {
            "Paused on the computer".to_string()
        } else if cg.is_none() {
            "This display is turned off on the computer".to_string()
        } else if native.is_none() && last_err.is_some() {
            last_err.clone().unwrap_or_default()
        } else {
            notice.clone()
        };
        if text != shown {
            send_all(&peers, &json!({"type":"status","text":text}));
            shown = text;
        }

        // ---- status for the UI ----
        let el = last_measure.elapsed();
        if el >= Duration::from_secs(1) {
            let f = counters.frames.swap(0, Ordering::Relaxed);
            let b = counters.bytes.swap(0, Ordering::Relaxed);
            let e = counters.encode_us.swap(0, Ordering::Relaxed);
            let secs = el.as_secs_f32();
            measured = (f as f32 / secs, (b as f32 * 8.0 / 1000.0 / secs) as u32, if f > 0 { e as f32 / f as f32 / 1000.0 } else { 0.0 });
            last_measure = Instant::now();
        }
        let mut st = lock(&h.status);
        let c = cur.unwrap_or(want_cfg);
        *st = StreamStatus {
            streaming: native.is_some(),
            error: last_err.clone().or_else(|| (!notice.is_empty()).then(|| notice.clone())),
            width: c.width,
            height: c.height,
            fps: c.fps,
            bitrate_kbps: c.bitrate_bps / 1000,
            high_profile: c.high_profile,
            measured_fps: measured.0,
            measured_kbps: measured.1,
            encode_ms: measured.2,
            quality_limitation_reason: ad.reason.into(),
            viewers: peers.values().map(|p| p.info.clone()).collect(),
        };
    }
    if let Some(n) = native.take() {
        let _ = tokio::task::spawn_blocking(move || drop(n)).await;
    }
}

/// Lower bitrate on sustained loss or an RTT rise well above the link's baseline; raise it
/// slowly when clean. Resolution/framerate only step down after 3 s of congestion at the
/// bitrate floor, so a brief WiFi hiccup never makes the picture blurry.
fn adapt(a: &mut Adaptive, d: &DisplayCfg, peers: &BTreeMap<u64, PeerState>) {
    let t = d.quality.target();
    let max = t.bitrate_kbps;
    let floor = (max * 40 / 100).max(1000);
    let loss = peers.values().filter_map(|p| p.info.loss).fold(0f32, f32::max);
    let rtt = peers.values().filter_map(|p| p.info.rtt_ms).fold(None, |m: Option<f32>, r| Some(m.map_or(r, |m| m.max(r))));
    let now = Instant::now();

    let mut rtt_bad = false;
    if let Some(r) = rtt {
        let base = a.base_rtt.map_or(r, |b| if r < b { r } else { b + (r - b) * 0.01 });
        a.base_rtt = Some(base);
        rtt_bad = r > base * 2.0 + 150.0;
    }
    a.congested_ticks = if loss > 0.05 || rtt_bad { a.congested_ticks + 1 } else { 0 };
    // Require two consecutive bad samples (1 s) before reacting.
    if a.congested_ticks >= 2 {
        a.clean_since = now;
        a.reason = "bandwidth";
        if now.duration_since(a.last_change) < Duration::from_millis(1500) {
            return;
        }
        if a.kbps > floor {
            a.kbps = (a.kbps * 4 / 5).max(floor);
            a.floor_since = None;
        } else {
            let since = *a.floor_since.get_or_insert(now);
            if now.duration_since(since) >= Duration::from_secs(3) {
                match d.quality.degradation {
                    Degradation::MaintainFramerate if a.res_step + 1 < RES_LADDER.len() => a.res_step += 1,
                    Degradation::MaintainResolution => {
                        // Skip ladder rungs that wouldn't lower the current framerate.
                        let cur = t.fps.min(FPS_LADDER[a.fps_step]);
                        while a.fps_step + 1 < FPS_LADDER.len() && FPS_LADDER[a.fps_step] >= cur {
                            a.fps_step += 1;
                        }
                    }
                    _ => {}
                }
                a.floor_since = Some(now);
            }
        }
        a.last_change = now;
    } else if a.congested_ticks == 0 && now.duration_since(a.clean_since) > Duration::from_secs(3) && now.duration_since(a.last_change) > Duration::from_secs(2) {
        a.floor_since = None;
        if a.res_step > 0 || a.fps_step > 0 {
            // Restore sharpness first; it matters most for desktop text.
            a.res_step = a.res_step.saturating_sub(1);
            a.fps_step = a.fps_step.saturating_sub(1);
        } else if a.kbps < max {
            a.kbps = (a.kbps * 5 / 4 + 200).min(max);
        }
        a.last_change = now;
        if a.kbps >= max && a.res_step == 0 && a.fps_step == 0 {
            a.reason = "none";
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offer(dw: u32, dh: u32, w: u32, h: u32, dpr: f32) -> Option<(u32, u32)> {
        match_suggestion(&DisplayCfg { width: dw, height: dh, ..Default::default() }, &Screen { w, h, dpr })
    }

    #[test]
    fn match_keeps_the_device_shape() {
        assert_eq!(offer(1920, 1080, 1366, 768, 1.0), None, "same shape");
        assert_eq!(offer(1920, 1080, 0, 0, 1.0), None, "unknown screen");
        for (w, h, dpr) in [(390, 844, 3.0), (844, 390, 3.0), (1024, 1366, 2.0), (1280, 853, 1.5), (5120, 2160, 1.0), (320, 480, 1.0)] {
            let (mw, mh) = offer(1920, 1080, w, h, dpr).unwrap();
            assert!((640..=3840).contains(&mw) && (480..=2400).contains(&mh) && mw % 2 == 0 && mh % 2 == 0);
            let err = (mw as f32 / mh as f32) / (w as f32 / h as f32) - 1.0;
            assert!(err.abs() < 0.02, "{w}x{h} -> {mw}x{mh}");
            assert_eq!(offer(mw, mh, w, h, dpr), None, "must not be offered again after matching");
        }
    }

    #[test]
    fn bitrate_drops_under_loss_and_recovers_to_the_target_only() {
        let d = DisplayCfg::default();
        let t0 = Instant::now() - Duration::from_secs(60);
        let mut a = Adaptive { kbps: 5000, res_step: 0, fps_step: 0, clean_since: t0, last_change: t0, floor_since: None, base_rtt: None, congested_ticks: 0, reason: "none" };
        let (tx, _rx) = mpsc::unbounded_channel();
        let mut peers = BTreeMap::new();
        peers.insert(1, PeerState { high: true, notify: tx, info: ViewerInfo { loss: Some(0.2), ..Default::default() } });
        adapt(&mut a, &d, &peers);
        assert_eq!(a.kbps, 5000, "one bad sample is not enough");
        adapt(&mut a, &d, &peers);
        assert_eq!((a.kbps, a.reason), (4000, "bandwidth"));
        peers.get_mut(&1).unwrap().info.loss = Some(0.0);
        for _ in 0..5 {
            (a.clean_since, a.last_change) = (t0, t0);
            adapt(&mut a, &d, &peers);
        }
        assert_eq!((a.kbps, a.reason), (5000, "none"));
    }
}
