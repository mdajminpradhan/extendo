//! Screen capture. One thread per stream: grab, convert, draw the pointer, encode.
use super::super::convert::{Nv12, Pointer, Rotation, Scaler};
use super::super::{StreamConfig, StreamSink};
use super::displays::{self, Monitor};
use super::encode::Encoder;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, Instant};
use windows::core::Interface;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Media::{timeBeginPeriod, timeEndPeriod};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
use windows::Win32::System::Power::{SetThreadExecutionState, ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED};
use windows::Win32::System::StationsAndDesktops::*;
use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST};
use windows::Win32::UI::WindowsAndMessaging::*;

enum Cmd {
    Update(StreamConfig),
    Key,
    Stop,
}

pub struct NativeStream {
    tx: Sender<Cmd>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl NativeStream {
    /// Blocks until the first picture source is open. Errors go to the sink.
    pub fn start(display_id: u32, cfg: StreamConfig, sink: Box<dyn StreamSink>) -> Option<Self> {
        let (tx, rx) = channel();
        let (ready_tx, ready_rx) = channel();
        let thread = std::thread::Builder::new()
            .name("extendo-capture".into())
            .spawn(move || {
                unsafe {
                    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                    timeBeginPeriod(1);
                    let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
                    // Someone is watching: don't let the idle timer switch the displays off.
                    SetThreadExecutionState(ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED);
                }
                if let Err(e) = run(display_id, cfg, &*sink, rx, &ready_tx) {
                    sink.error(e);
                }
                drop(ready_tx);
                unsafe {
                    SetThreadExecutionState(ES_CONTINUOUS);
                    timeEndPeriod(1);
                    CoUninitialize();
                }
            })
            .ok()?;
        if ready_rx.recv().is_err() {
            let _ = thread.join();
            return None;
        }
        Some(NativeStream { tx, thread: Some(thread) })
    }

    pub fn update(&self, cfg: StreamConfig) {
        let _ = self.tx.send(Cmd::Update(cfg));
    }

    pub fn force_keyframe(&self) {
        let _ = self.tx.send(Cmd::Key);
    }
}

impl Drop for NativeStream {
    fn drop(&mut self) {
        let _ = self.tx.send(Cmd::Stop);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

const LOCKED: &str = "The PC is locked or asking for permission. The picture returns once that's done.";
const SEARCHING: &str = "Waiting for the display…";

fn run(id: u32, mut cfg: StreamConfig, sink: &dyn StreamSink, rx: Receiver<Cmd>, ready: &Sender<()>) -> Result<(), String> {
    let mut enc = Encoder::new(cfg, true)?;
    let mut pic = Nv12::default();
    let mut source: Option<Source> = None;
    let mut have_picture = false;
    let mut force_key = true;
    let start = Instant::now();
    let mut lost_since = Instant::now();
    let mut retry_at = Instant::now();
    let mut last_encode = Instant::now() - Duration::from_secs(1);
    let mut last_change = Instant::now();
    let mut refines = 0;
    let mut noticed = "";
    let mut gdi_until: Option<Instant> = None;
    let mut started = false;

    loop {
        loop {
            match rx.try_recv() {
                Ok(Cmd::Update(c)) => {
                    let resized = (c.width, c.height) != (cfg.width, cfg.height);
                    cfg = c;
                    enc.update(cfg)?;
                    if resized {
                        // Nothing may change on screen for a while, so redraw at the new size now.
                        force_key = true;
                        have_picture = false;
                    }
                }
                Ok(Cmd::Key) => force_key = true,
                Ok(Cmd::Stop) | Err(std::sync::mpsc::TryRecvError::Disconnected) => return Ok(()),
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
            }
        }

        if source.is_none() {
            if Instant::now() < retry_at {
                std::thread::sleep(Duration::from_millis(20));
                continue;
            }
            let locked = !follow_input_desktop();
            let opened = if locked {
                Err(LOCKED.to_string())
            } else {
                match displays::find(id) {
                    None => Err(SEARCHING.to_string()),
                    Some(m) => Source::open(&m, gdi_until.is_some_and(|t| Instant::now() < t)),
                }
            };
            match opened {
                Ok(s) => {
                    source = Some(s);
                    have_picture = false;
                    if !noticed.is_empty() {
                        sink.notice("");
                        noticed = "";
                    }
                    if !started {
                        started = true;
                        let _ = ready.send(());
                    }
                }
                Err(e) => {
                    retry_at = Instant::now() + Duration::from_millis(250);
                    let limit = if locked { u64::MAX } else { 5 };
                    if !started && (locked || lost_since.elapsed().as_secs() >= 5) {
                        // Report back instead of blocking the caller; a lock screen can stay for hours.
                        if !locked {
                            return Err(e);
                        }
                        started = true;
                        let _ = ready.send(());
                    }
                    if lost_since.elapsed().as_secs() > limit {
                        return Err(if e == SEARCHING { "The display is no longer connected".into() } else { e });
                    }
                    let now = if locked { LOCKED } else { SEARCHING };
                    if noticed != now && lost_since.elapsed() > Duration::from_millis(700) {
                        sink.notice(now);
                        noticed = now;
                    }
                    continue;
                }
            }
        }

        let src = source.as_mut().unwrap();
        // Keep to the frame rate; changes meanwhile are collected by the system.
        let gap = Duration::from_secs_f64(1.0 / cfg.fps.max(1) as f64);
        let rest = gap.saturating_sub(last_encode.elapsed());
        if !rest.is_zero() {
            std::thread::sleep(rest);
        }
        let changed = match src.poll(if have_picture && !force_key { 33 } else { 5 }) {
            Ok(c) => c,
            Err(e) => {
                tracing::info!(id, reason = %e, "capture interrupted; reopening");
                source = None;
                lost_since = Instant::now();
                retry_at = Instant::now();
                continue;
            }
        };
        if changed {
            last_change = Instant::now();
            refines = 0;
        }
        // A still picture was encoded in a hurry while it moved; send it a few more times to sharpen it.
        let refine = !changed && have_picture && refines < 4 && last_change.elapsed() > Duration::from_millis(200) * (refines + 1);
        if !(changed || refine || force_key || !have_picture) || !src.has_picture() {
            // Some setups never deliver a first frame through duplication; GDI always does.
            if !src.has_picture() && src.opened.elapsed() > Duration::from_secs(3) {
                tracing::warn!(id, "no picture from desktop duplication; using GDI");
                gdi_until = Some(Instant::now() + Duration::from_secs(600));
                source = None;
                lost_since = Instant::now();
            }
            continue;
        }
        refines += refine as u32;
        if changed || !have_picture {
            pic.resize(cfg.width as usize, cfg.height as usize);
            if let Err(e) = src.render(&mut pic) {
                tracing::info!(id, reason = %e, "capture interrupted while drawing; reopening");
                source = None;
                lost_since = Instant::now();
                continue;
            }
            have_picture = true;
        }
        let t0 = Instant::now();
        last_encode = t0;
        let pts = start.elapsed().as_micros() as i64;
        let packets = enc.encode(&pic, force_key)?;
        let us = t0.elapsed().as_micros() as u32;
        for p in packets {
            force_key &= !p.key;
            sink.frame(&p.data, pts, p.key, us);
        }
    }
}

/// Attach to the desktop that currently has the user's input. False while that is the lock
/// screen or a permission prompt, which normal programs can't see.
fn follow_input_desktop() -> bool {
    unsafe {
        let Ok(d) = OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_ACCESS_FLAGS(DESKTOP_READOBJECTS.0 | DESKTOP_CREATEWINDOW.0 | DESKTOP_WRITEOBJECTS.0)) else {
            // Services and some remote sessions have no input desktop at all; those can still capture.
            return GetLastError() != ERROR_ACCESS_DENIED;
        };
        let _ = SetThreadDesktop(d);
        let _ = CloseDesktop(d);
        true
    }
}

struct Source {
    kind: SourceKind,
    opened: Instant,
}

enum SourceKind {
    Dda(Box<Dda>),
    Gdi(Box<Gdi>),
}

impl Source {
    fn open(m: &Monitor, prefer_gdi: bool) -> Result<Source, String> {
        let force = std::env::var_os("EXTENDO_CAPTURE_GDI").is_some();
        let kind = if prefer_gdi || force {
            SourceKind::Gdi(Box::new(Gdi::open(m)?))
        } else {
            match Dda::open(m) {
                Ok(d) => SourceKind::Dda(Box::new(d)),
                // The desktop is being switched or rearranged: wait rather than fall back.
                Err(e) if matches!(e.code(), E_ACCESSDENIED | DXGI_ERROR_SESSION_DISCONNECTED | DXGI_ERROR_ACCESS_LOST | DXGI_ERROR_MODE_CHANGE_IN_PROGRESS) => {
                    return Err(format!("Screen capture is not possible right now: {}", e.message()));
                }
                Err(e) => {
                    tracing::info!(display = %m.gdi, reason = %e.message(), code = format!("{:#010x}", e.code().0), "desktop duplication unavailable; using GDI");
                    SourceKind::Gdi(Box::new(Gdi::open(m)?))
                }
            }
        };
        let name = if matches!(kind, SourceKind::Dda(_)) { "desktop duplication" } else { "GDI" };
        tracing::info!(display = %m.gdi, w = m.w, h = m.h, method = name, "capturing");
        Ok(Source { kind, opened: Instant::now() })
    }

    /// Wait for something new on screen. Err when capture has to be reopened.
    fn poll(&mut self, ms: u32) -> Result<bool, String> {
        match &mut self.kind {
            SourceKind::Dda(d) => d.poll(ms).map_err(|e| e.message().to_string()),
            SourceKind::Gdi(g) => g.poll(ms),
        }
    }

    fn has_picture(&self) -> bool {
        match &self.kind {
            SourceKind::Dda(d) => d.fresh,
            SourceKind::Gdi(g) => g.fresh,
        }
    }

    fn render(&mut self, out: &mut Nv12) -> Result<(), String> {
        match &mut self.kind {
            SourceKind::Dda(d) => d.render(out).map_err(|e| e.message().to_string()),
            SourceKind::Gdi(g) => {
                g.render(out);
                Ok(())
            }
        }
    }
}

type Win<T> = windows::core::Result<T>;

/// Scales and converts to NV12 on the graphics card.
struct GpuConvert {
    size: (u32, u32),
    video: ID3D11VideoContext,
    processor: ID3D11VideoProcessor,
    input: ID3D11VideoProcessorInputView,
    output: ID3D11VideoProcessorOutputView,
    target: ID3D11Texture2D,
    staging: ID3D11Texture2D,
}

struct Dda {
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    dup: IDXGIOutputDuplication,
    /// Our copy of the screen, so the pointer can move without a new screen picture.
    screen: ID3D11Texture2D,
    sw: u32,
    sh: u32,
    rot: Rotation,
    fresh: bool,
    pointer: Pointer,
    shape: Vec<u8>,
    gpu: Option<GpuConvert>,
    gpu_failed: bool,
    cpu: Option<ID3D11Texture2D>,
    scaler: Scaler,
}

fn texture(dev: &ID3D11Device, w: u32, h: u32, format: DXGI_FORMAT, usage: D3D11_USAGE, bind: u32, cpu: u32) -> Win<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: usage,
        BindFlags: bind,
        CPUAccessFlags: cpu,
        MiscFlags: 0,
    };
    let mut t = None;
    unsafe { dev.CreateTexture2D(&desc, None, Some(&mut t))? };
    t.ok_or_else(|| E_FAIL.into())
}

impl Dda {
    fn open(m: &Monitor) -> Win<Dda> {
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
            let mut i = 0;
            while let Ok(adapter) = factory.EnumAdapters1(i) {
                i += 1;
                let mut j = 0;
                while let Ok(output) = adapter.EnumOutputs(j) {
                    j += 1;
                    let desc = output.GetDesc()?;
                    if super::from_wide(&desc.DeviceName) == m.gdi {
                        return Self::with(&adapter, &output);
                    }
                }
            }
        }
        Err(DXGI_ERROR_NOT_FOUND.into())
    }

    unsafe fn with(adapter: &IDXGIAdapter1, output: &IDXGIOutput) -> Win<Dda> {
        let (mut device, mut ctx) = (None, None);
        let levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_9_3];
        let mut create = |flags| unsafe {
            D3D11CreateDevice(adapter, D3D_DRIVER_TYPE_UNKNOWN, HMODULE::default(), flags, Some(&levels), D3D11_SDK_VERSION, Some(&mut device), None, Some(&mut ctx))
        };
        create(D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT).or_else(|_| create(D3D11_CREATE_DEVICE_BGRA_SUPPORT))?;
        let (device, ctx) = (device.ok_or(E_FAIL)?, ctx.ok_or(E_FAIL)?);
        let dup = unsafe { output.cast::<IDXGIOutput1>()?.DuplicateOutput(&device)? };
        let d = unsafe { dup.GetDesc() };
        let rot = match d.Rotation {
            DXGI_MODE_ROTATION_ROTATE90 => Rotation::R90,
            DXGI_MODE_ROTATION_ROTATE180 => Rotation::R180,
            DXGI_MODE_ROTATION_ROTATE270 => Rotation::R270,
            _ => Rotation::None,
        };
        // The mode is given for the upright desktop; the picture itself is not rotated.
        let (mut sw, mut sh) = (d.ModeDesc.Width, d.ModeDesc.Height);
        if matches!(rot, Rotation::R90 | Rotation::R270) {
            (sw, sh) = (sh, sw);
        }
        let screen = texture(&device, sw, sh, DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_USAGE_DEFAULT, D3D11_BIND_RENDER_TARGET.0 as u32, 0)?;
        Ok(Dda { device, ctx, dup, screen, sw, sh, rot, fresh: false, pointer: Pointer::default(), shape: vec![], gpu: None, gpu_failed: false, cpu: None, scaler: Scaler::default() })
    }

    fn poll(&mut self, ms: u32) -> Win<bool> {
        unsafe {
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut res = None;
            match self.dup.AcquireNextFrame(ms, &mut info, &mut res) {
                Ok(()) => {}
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(false),
                Err(e) => return Err(e),
            }
            let r = self.take(&info, res);
            self.dup.ReleaseFrame()?;
            r
        }
    }

    unsafe fn take(&mut self, info: &DXGI_OUTDUPL_FRAME_INFO, res: Option<IDXGIResource>) -> Win<bool> {
        let mut changed = false;
        if info.LastPresentTime != 0 || !self.fresh {
            if let Some(res) = res {
                let tex: ID3D11Texture2D = res.cast()?;
                let mut d = D3D11_TEXTURE2D_DESC::default();
                unsafe { tex.GetDesc(&mut d) };
                if (d.Width, d.Height) != (self.sw, self.sh) || d.Format != DXGI_FORMAT_B8G8R8A8_UNORM {
                    return Err(DXGI_ERROR_ACCESS_LOST.into());
                }
                unsafe { self.ctx.CopyResource(&self.screen, &tex) };
                // The very first frame can be an empty one that only announces the pointer.
                self.fresh |= info.LastPresentTime != 0 || info.AccumulatedFrames > 0;
                changed = true;
            }
        }
        if info.LastMouseUpdateTime != 0 {
            changed = true;
            self.pointer.visible = info.PointerPosition.Visible.as_bool();
            if self.pointer.visible {
                self.pointer.x = info.PointerPosition.Position.x;
                self.pointer.y = info.PointerPosition.Position.y;
            }
        }
        if info.PointerShapeBufferSize > 0 {
            self.shape.resize(info.PointerShapeBufferSize as usize, 0);
            let mut si = DXGI_OUTDUPL_POINTER_SHAPE_INFO::default();
            let mut need = 0;
            if unsafe { self.dup.GetFramePointerShape(self.shape.len() as u32, self.shape.as_mut_ptr().cast(), &mut need, &mut si) }.is_ok() {
                self.pointer.set_shape(si.Type, si.Width as usize, si.Height as usize, si.Pitch as usize, &self.shape);
                changed = true;
            }
        }
        Ok(changed)
    }

    fn render(&mut self, out: &mut Nv12) -> Win<()> {
        // The graphics card path has no rotation: few drivers support it.
        if self.rot == Rotation::None && !self.gpu_failed {
            match self.render_gpu(out) {
                Ok(()) => {
                    self.pointer.draw(out, self.sw as usize, self.sh as usize);
                    return Ok(());
                }
                Err(e) if matches!(e.code(), DXGI_ERROR_DEVICE_REMOVED | DXGI_ERROR_DEVICE_RESET) => return Err(e),
                Err(e) => {
                    tracing::info!(reason = %e.message(), "converting the picture on the CPU");
                    self.gpu_failed = true;
                    self.gpu = None;
                }
            }
        }
        if self.cpu.is_none() {
            self.cpu = Some(texture(&self.device, self.sw, self.sh, DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ.0 as u32)?);
        }
        let t = self.cpu.as_ref().unwrap();
        let (w, h) = (self.sw as usize, self.sh as usize);
        unsafe {
            self.ctx.CopyResource(t, &self.screen);
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            self.ctx.Map(t, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
            let pitch = m.RowPitch as usize;
            let px = std::slice::from_raw_parts(m.pData as *const u8, pitch * (h - 1) + w * 4);
            self.scaler.convert(px, pitch, w, h, self.rot, out);
            self.ctx.Unmap(t, 0);
        }
        let (dw, dh) = if matches!(self.rot, Rotation::R90 | Rotation::R270) { (h, w) } else { (w, h) };
        self.pointer.draw(out, dw, dh);
        Ok(())
    }

    fn render_gpu(&mut self, out: &mut Nv12) -> Win<()> {
        let size = (out.w as u32, out.h as u32);
        if self.gpu.as_ref().is_none_or(|g| g.size != size) {
            self.gpu = None;
            self.gpu = Some(self.gpu_convert(size)?);
        }
        let g = self.gpu.as_ref().unwrap();
        unsafe {
            let mut stream = [D3D11_VIDEO_PROCESSOR_STREAM { Enable: true.into(), pInputSurface: std::mem::ManuallyDrop::new(Some(g.input.clone())), ..Default::default() }];
            let r = g.video.VideoProcessorBlt(&g.processor, &g.output, 0, &stream);
            std::mem::ManuallyDrop::drop(&mut stream[0].pInputSurface);
            r?;
            self.ctx.CopyResource(&g.staging, &g.target);
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            self.ctx.Map(&g.staging, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
            let (w, h, pitch) = (out.w, out.h, m.RowPitch as usize);
            let p = m.pData as *const u8;
            for y in 0..h {
                std::ptr::copy_nonoverlapping(p.add(y * pitch), out.y.as_mut_ptr().add(y * w), w);
            }
            let p = p.add(pitch * h);
            for y in 0..h / 2 {
                std::ptr::copy_nonoverlapping(p.add(y * pitch), out.uv.as_mut_ptr().add(y * w), w);
            }
            self.ctx.Unmap(&g.staging, 0);
        }
        Ok(())
    }

    fn gpu_convert(&self, (w, h): (u32, u32)) -> Win<GpuConvert> {
        unsafe {
            let vdev: ID3D11VideoDevice = self.device.cast()?;
            let video: ID3D11VideoContext = self.ctx.cast()?;
            let rate = DXGI_RATIONAL { Numerator: 60, Denominator: 1 };
            let content = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputFrameRate: rate,
                InputWidth: self.sw,
                InputHeight: self.sh,
                OutputFrameRate: rate,
                OutputWidth: w,
                OutputHeight: h,
                Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
            };
            let en = vdev.CreateVideoProcessorEnumerator(&content)?;
            let processor = vdev.CreateVideoProcessor(&en, 0)?;
            let target = texture(&self.device, w, h, DXGI_FORMAT_NV12, D3D11_USAGE_DEFAULT, D3D11_BIND_RENDER_TARGET.0 as u32, 0)?;
            let staging = texture(&self.device, w, h, DXGI_FORMAT_NV12, D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ.0 as u32)?;
            let mut input = None;
            let id = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC { ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D, ..Default::default() };
            vdev.CreateVideoProcessorInputView(&self.screen, &en, &id, Some(&mut input))?;
            let mut output = None;
            let od = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC { ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D, ..Default::default() };
            vdev.CreateVideoProcessorOutputView(&target, &en, &od, Some(&mut output))?;
            // Input: full-range RGB. Output: BT.709, 16-235 (bit 2 = matrix, bits 4-5 = nominal range).
            video.VideoProcessorSetStreamColorSpace(&processor, 0, &D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 0 });
            video.VideoProcessorSetOutputColorSpace(&processor, &D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: (1 << 2) | (1 << 4) });
            // No "enhancements": they smear text.
            video.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
            let all = |w: u32, h: u32| RECT { left: 0, top: 0, right: w as i32, bottom: h as i32 };
            video.VideoProcessorSetStreamSourceRect(&processor, 0, true, Some(&all(self.sw, self.sh)));
            video.VideoProcessorSetStreamDestRect(&processor, 0, true, Some(&all(w, h)));
            video.VideoProcessorSetOutputTargetRect(&processor, true, Some(&all(w, h)));
            Ok(GpuConvert { size: (w, h), video, processor, input: input.ok_or(E_FAIL)?, output: output.ok_or(E_FAIL)?, target, staging })
        }
    }
}

/// Plain GDI screenshots: slower, but they work without a real graphics driver.
struct Gdi {
    m: Monitor,
    screen: HDC,
    mem: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    len: usize,
    hash: u64,
    fresh: bool,
    checked: Instant,
    scaler: Scaler,
}

impl Gdi {
    fn open(m: &Monitor) -> Result<Gdi, String> {
        unsafe {
            let screen = GetDC(None);
            if screen.is_invalid() {
                return Err("Screen capture is not possible in this session".into());
            }
            let mem = CreateCompatibleDC(Some(screen));
            let bi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: m.w as i32,
                    biHeight: -(m.h as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let bmp = match CreateDIBSection(Some(screen), &bi, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(b) if !bits.is_null() => b,
                _ => {
                    let _ = DeleteDC(mem);
                    ReleaseDC(None, screen);
                    return Err("Not enough memory to capture the screen".into());
                }
            };
            let old = SelectObject(mem, bmp.into());
            Ok(Gdi { m: m.clone(), screen, mem, bmp, old, bits: bits.cast(), len: (m.w * m.h * 4) as usize, hash: 0, fresh: false, checked: Instant::now(), scaler: Scaler::default() })
        }
    }

    fn pixels(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.bits, self.len) }
    }

    fn poll(&mut self, ms: u32) -> Result<bool, String> {
        unsafe {
            // GDI has no "display changed" signal, so look for it now and then.
            if self.checked.elapsed() > Duration::from_secs(1) {
                self.checked = Instant::now();
                match displays::find(self.m.id()) {
                    Some(n) if (n.x, n.y, n.w, n.h) == (self.m.x, self.m.y, self.m.w, self.m.h) => {}
                    _ => return Err("the display changed".into()),
                }
                if !follow_input_desktop() {
                    return Err("the desktop is locked".into());
                }
            }
            BitBlt(self.mem, 0, 0, self.m.w as i32, self.m.h as i32, Some(self.screen), self.m.x, self.m.y, SRCCOPY | CAPTUREBLT).map_err(|e| e.message().to_string())?;
            self.draw_pointer();
            let _ = GdiFlush();
        }
        let h = hash(self.pixels());
        if h == self.hash && self.fresh {
            std::thread::sleep(Duration::from_millis(ms.min(15) as u64));
            return Ok(false);
        }
        self.hash = h;
        self.fresh = true;
        Ok(true)
    }

    unsafe fn draw_pointer(&self) {
        unsafe {
            let mut ci = CURSORINFO { cbSize: size_of::<CURSORINFO>() as u32, ..Default::default() };
            if GetCursorInfo(&mut ci).is_err() || ci.flags != CURSOR_SHOWING {
                return;
            }
            let mut ii = ICONINFO::default();
            if GetIconInfo(ci.hCursor.into(), &mut ii).is_err() {
                return;
            }
            let (x, y) = (ci.ptScreenPos.x - self.m.x - ii.xHotspot as i32, ci.ptScreenPos.y - self.m.y - ii.yHotspot as i32);
            let _ = DrawIconEx(self.mem, x, y, ci.hCursor.into(), 0, 0, 0, None, DI_NORMAL);
            for b in [ii.hbmColor, ii.hbmMask] {
                if !b.is_invalid() {
                    let _ = DeleteObject(b.into());
                }
            }
        }
    }

    fn render(&mut self, out: &mut Nv12) {
        let (w, h) = (self.m.w as usize, self.m.h as usize);
        let px = unsafe { std::slice::from_raw_parts(self.bits, self.len) };
        self.scaler.convert(px, w * 4, w, h, Rotation::None, out);
    }
}

impl Drop for Gdi {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.mem, self.old);
            let _ = DeleteObject(self.bmp.into());
            let _ = DeleteDC(self.mem);
            ReleaseDC(None, self.screen);
        }
    }
}

fn hash(data: &[u8]) -> u64 {
    data.chunks_exact(8).fold(0xcbf29ce484222325, |h: u64, c| {
        (h.rotate_left(5) ^ u64::from_le_bytes(c.try_into().unwrap())).wrapping_mul(0x9e3779b97f4a7c15)
    })
}
