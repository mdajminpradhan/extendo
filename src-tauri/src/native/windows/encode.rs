//! H.264 encoding: the graphics card's Media Foundation encoder, with OpenH264 as the fallback.
use super::super::convert::Nv12;
use super::super::h264::{Packet, Packetizer, Software};
use super::super::StreamConfig;
use std::time::{Duration, Instant};
use windows::core::{Interface, GUID, HRESULT};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};
use windows::Win32::System::Variant::VARIANT;

/// Media Foundation entry points, looked up at run time: the "N" editions of Windows don't have
/// these DLLs, and linking to them would keep Extendo from starting there.
struct Mf {
    enum_ex: unsafe extern "system" fn(GUID, MFT_ENUM_FLAG, *const MFT_REGISTER_TYPE_INFO, *const MFT_REGISTER_TYPE_INFO, *mut *mut Option<IMFActivate>, *mut u32) -> HRESULT,
    media_type: unsafe extern "system" fn(*mut Option<IMFMediaType>) -> HRESULT,
    sample: unsafe extern "system" fn(*mut Option<IMFSample>) -> HRESULT,
    buffer: unsafe extern "system" fn(u32, *mut Option<IMFMediaBuffer>) -> HRESULT,
}

fn mf() -> Option<&'static Mf> {
    static MF: std::sync::OnceLock<Option<Mf>> = std::sync::OnceLock::new();
    MF.get_or_init(|| unsafe {
        let m = LoadLibraryExW(windows::core::w!("mfplat.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
        macro_rules! f {
            ($n:literal) => {
                std::mem::transmute(GetProcAddress(m, windows::core::s!($n))?)
            };
        }
        let startup: unsafe extern "system" fn(u32, u32) -> HRESULT = f!("MFStartup");
        let r = startup(MF_VERSION, MFSTARTUP_LITE);
        if r.is_err() {
            tracing::warn!(error = %r.message(), "Media Foundation is not usable");
            return None;
        }
        Some(Mf { enum_ex: f!("MFTEnumEx"), media_type: f!("MFCreateMediaType"), sample: f!("MFCreateSample"), buffer: f!("MFCreateMemoryBuffer") })
    })
    .as_ref()
}

fn err(what: &'static str) -> impl Fn(windows::core::Error) -> String {
    move |e| format!("{what}: {} ({:#010x})", e.message(), e.code().0)
}

fn pair(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | lo as u64
}

pub struct Hardware {
    mft: IMFTransform,
    events: IMFMediaEventGenerator,
    codec: Option<ICodecAPI>,
    activate: IMFActivate,
    cfg: StreamConfig,
    packets: Packetizer,
    need_input: u32,
    have_output: u32,
    /// Frames sent in minus packets received.
    pending: u32,
    out_size: u32,
    own_samples: bool,
    seq: i64,
}

impl Drop for Hardware {
    fn drop(&mut self) {
        unsafe {
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let _ = self.activate.ShutdownObject();
        }
    }
}

impl Hardware {
    pub fn new(cfg: StreamConfig) -> Result<Self, String> {
        let mf = mf().ok_or("Media Foundation is missing (Windows N edition?)")?;
        let input = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_NV12 };
        let output = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_H264 };
        let mut list: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut n = 0;
        let flags = MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER;
        unsafe { (mf.enum_ex)(MFT_CATEGORY_VIDEO_ENCODER, flags, &input, &output, &mut list, &mut n) }.ok().map_err(err("listing encoders"))?;
        let found: Vec<IMFActivate> = (0..n as usize).filter_map(|i| unsafe { (*list.add(i)).take() }).collect();
        unsafe { CoTaskMemFree(Some(list.cast())) };
        let mut last = String::from("no hardware encoder");
        for a in found {
            let name = friendly_name(&a);
            match Self::open(mf, a, cfg) {
                Ok(h) => {
                    tracing::info!(encoder = %name, w = cfg.width, h = cfg.height, "hardware encoder ready");
                    return Ok(h);
                }
                Err(e) => {
                    tracing::warn!(encoder = %name, error = %e, "hardware encoder rejected the settings");
                    last = e;
                }
            }
        }
        Err(last)
    }

    fn open(mf: &Mf, activate: IMFActivate, cfg: StreamConfig) -> Result<Self, String> {
        unsafe {
            let mft: IMFTransform = activate.ActivateObject().map_err(err("open"))?;
            let attrs = mft.GetAttributes().map_err(err("attributes"))?;
            attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1).map_err(err("unlock"))?;
            let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
            let codec: Option<ICodecAPI> = mft.cast().ok();
            if let Some(c) = &codec {
                let set = |k: &GUID, v: VARIANT| {
                    let _ = c.SetValue(k, &v);
                };
                set(&CODECAPI_AVEncCommonRateControlMode, VARIANT::from(eAVEncCommonRateControlMode_CBR.0 as u32));
                set(&CODECAPI_AVEncCommonMeanBitRate, VARIANT::from(cfg.bitrate_bps));
                set(&CODECAPI_AVLowLatencyMode, VARIANT::from(true));
                set(&CODECAPI_AVEncMPVDefaultBPictureCount, VARIANT::from(0u32));
                // 0 asks for keyframes on demand only, but some drivers take it as "every frame".
                let gop = if cfg.keyframe_interval_s > 0 { cfg.keyframe_interval_s * cfg.fps } else { 0xffff };
                set(&CODECAPI_AVEncMPVGOPSize, VARIANT::from(gop));
            }
            let video_type = |sub: &GUID| -> Result<IMFMediaType, String> {
                let mut t = None;
                (mf.media_type)(&mut t).ok().map_err(err("media type"))?;
                let t = t.ok_or("media type")?;
                let r = (|| {
                    t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                    t.SetGUID(&MF_MT_SUBTYPE, sub)?;
                    t.SetUINT64(&MF_MT_FRAME_SIZE, pair(cfg.width, cfg.height))?;
                    t.SetUINT64(&MF_MT_FRAME_RATE, pair(cfg.fps, 1))?;
                    t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pair(1, 1))?;
                    t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
                    t.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
                    t.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
                    t.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
                    t.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32)
                })();
                r.map_err(err("media type"))?;
                Ok(t)
            };
            let out = video_type(&MFVideoFormat_H264)?;
            let _ = out.SetUINT32(&MF_MT_AVG_BITRATE, cfg.bitrate_bps);
            let profile = if cfg.high_profile { eAVEncH264VProfile_High } else { eAVEncH264VProfile_Base };
            let _ = out.SetUINT32(&MF_MT_MPEG2_PROFILE, profile.0 as u32);
            mft.SetOutputType(0, &out, 0).map_err(err("output format"))?;
            mft.SetInputType(0, &video_type(&MFVideoFormat_NV12)?, 0).map_err(err("input format"))?;

            let mut packets = Packetizer::default();
            if let Ok(t) = mft.GetOutputCurrentType(0) {
                if let Ok(n) = t.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER) {
                    let mut b = vec![0; n as usize];
                    if t.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut b, None).is_ok() {
                        packets.learn(&b);
                    }
                }
            }
            let info = mft.GetOutputStreamInfo(0).map_err(err("stream info"))?;
            let provides = MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0;
            let events: IMFMediaEventGenerator = mft.cast().map_err(err("events"))?;
            for m in [MFT_MESSAGE_COMMAND_FLUSH, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, MFT_MESSAGE_NOTIFY_START_OF_STREAM] {
                mft.ProcessMessage(m, 0).map_err(err("start"))?;
            }
            Ok(Hardware {
                mft,
                events,
                codec,
                activate,
                cfg,
                packets,
                need_input: 0,
                have_output: 0,
                pending: 0,
                out_size: info.cbSize.max(cfg.width * cfg.height * 2),
                own_samples: info.dwFlags & provides as u32 != 0,
                seq: 0,
            })
        }
    }

    pub fn update(&mut self, cfg: StreamConfig) -> bool {
        let mut same = cfg;
        same.bitrate_bps = self.cfg.bitrate_bps;
        if same != self.cfg {
            return false;
        }
        let Some(c) = &self.codec else { return false };
        self.cfg = cfg;
        unsafe { c.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &VARIANT::from(cfg.bitrate_bps)) }.is_ok()
    }

    fn pump(&mut self) -> Result<(), String> {
        loop {
            match unsafe { self.events.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                Ok(e) => {
                    let kind = unsafe { e.GetType() }.map_err(err("event"))?;
                    if kind == METransformNeedInput.0 as u32 {
                        self.need_input += 1;
                    } else if kind == METransformHaveOutput.0 as u32 {
                        self.have_output += 1;
                    } else if kind == MEError.0 as u32 {
                        return Err("the graphics driver reported an encoder error".into());
                    }
                }
                Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => return Ok(()),
                Err(e) => return Err(err("event")(e)),
            }
        }
    }

    fn wait(&mut self, limit: Duration, ready: impl Fn(&Self) -> bool) -> Result<bool, String> {
        let end = Instant::now() + limit;
        loop {
            self.pump()?;
            if ready(self) {
                return Ok(true);
            }
            if Instant::now() >= end {
                return Ok(false);
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    pub fn encode(&mut self, f: &Nv12, key: bool) -> Result<Vec<Packet>, String> {
        let mut out = Vec::new();
        if !self.wait(Duration::from_millis(500), |s| s.need_input > 0 || s.have_output > 0)? {
            return Err("the hardware encoder stopped responding".into());
        }
        while self.have_output > 0 {
            out.extend(self.output()?);
        }
        if self.need_input == 0 && !self.wait(Duration::from_millis(500), |s| s.need_input > 0)? {
            return Err("the hardware encoder stopped accepting frames".into());
        }
        if key {
            if let Some(c) = &self.codec {
                let _ = unsafe { c.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &VARIANT::from(1u32)) };
            }
        }
        self.input(f)?;
        self.need_input -= 1;
        self.pending += 1;
        // Normally the packet is ready within a few milliseconds. Encoders that insist on
        // buffering get a bounded wait, and are given up on when too much piles up.
        if self.wait(Duration::from_millis(if self.pending > 2 { 5 } else { 60 }), |s| s.have_output > 0)? {
            while self.have_output > 0 {
                out.extend(self.output()?);
                self.pump()?;
            }
        }
        if self.pending > 12 {
            return Err("the hardware encoder delays the picture too much".into());
        }
        Ok(out)
    }

    fn input(&mut self, f: &Nv12) -> Result<(), String> {
        let mf = mf().ok_or("Media Foundation")?;
        let len = f.y.len() + f.uv.len();
        unsafe {
            let (mut b, mut s) = (None, None);
            (mf.buffer)(len as u32, &mut b).ok().map_err(err("buffer"))?;
            (mf.sample)(&mut s).ok().map_err(err("sample"))?;
            let (b, s) = (b.ok_or("buffer")?, s.ok_or("sample")?);
            let mut p = std::ptr::null_mut();
            b.Lock(&mut p, None, None).map_err(err("buffer"))?;
            std::ptr::copy_nonoverlapping(f.y.as_ptr(), p, f.y.len());
            std::ptr::copy_nonoverlapping(f.uv.as_ptr(), p.add(f.y.len()), f.uv.len());
            b.Unlock().map_err(err("buffer"))?;
            b.SetCurrentLength(len as u32).map_err(err("buffer"))?;
            s.AddBuffer(&b).map_err(err("sample"))?;
            let step = 10_000_000 / self.cfg.fps.max(1) as i64;
            s.SetSampleTime(self.seq * step).map_err(err("sample"))?;
            s.SetSampleDuration(step).map_err(err("sample"))?;
            self.seq += 1;
            self.mft.ProcessInput(0, &s, 0).map_err(err("encode"))
        }
    }

    fn output(&mut self) -> Result<Option<Packet>, String> {
        let mf = mf().ok_or("Media Foundation")?;
        self.have_output -= 1;
        unsafe {
            let mut sample = None;
            if !self.own_samples {
                let mut b = None;
                (mf.buffer)(self.out_size, &mut b).ok().map_err(err("buffer"))?;
                (mf.sample)(&mut sample).ok().map_err(err("sample"))?;
                sample.as_ref().ok_or("sample")?.AddBuffer(&b.ok_or("buffer")?).map_err(err("sample"))?;
            }
            let mut d = [MFT_OUTPUT_DATA_BUFFER { pSample: std::mem::ManuallyDrop::new(sample), ..Default::default() }];
            let mut status = 0;
            let r = self.mft.ProcessOutput(0, &mut d, &mut status);
            let [d] = d;
            let sample = std::mem::ManuallyDrop::into_inner(d.pSample);
            drop(std::mem::ManuallyDrop::into_inner(d.pEvents));
            match r {
                Ok(()) => {}
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    let t = self.mft.GetOutputAvailableType(0, 0).map_err(err("format change"))?;
                    self.mft.SetOutputType(0, &t, 0).map_err(err("format change"))?;
                    return Ok(None);
                }
                Err(e) => return Err(err("encode")(e)),
            }
            self.pending = self.pending.saturating_sub(1);
            let Some(s) = sample else { return Ok(None) };
            let b = s.ConvertToContiguousBuffer().map_err(err("packet"))?;
            let (mut p, mut n) = (std::ptr::null_mut(), 0);
            b.Lock(&mut p, None, Some(&mut n)).map_err(err("packet"))?;
            let packet = self.packets.packet(std::slice::from_raw_parts(p, n as usize));
            let _ = b.Unlock();
            Ok(packet)
        }
    }
}

fn friendly_name(a: &IMFActivate) -> String {
    let mut p = windows::core::PWSTR::null();
    let mut n = 0;
    unsafe {
        if a.GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut p, &mut n).is_err() || p.is_null() {
            return "unknown".into();
        }
        let s = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0.cast()));
        s
    }
}

enum Kind {
    Hardware(Box<Hardware>),
    Software(Box<Software>),
}

/// Picks the best working encoder and switches to software when the hardware one fails.
pub struct Encoder {
    kind: Kind,
    cfg: StreamConfig,
    hardware_failed: bool,
}

impl Encoder {
    pub fn new(cfg: StreamConfig, allow_hardware: bool) -> Result<Self, String> {
        if allow_hardware && std::env::var_os("EXTENDO_SOFTWARE_ENCODER").is_none() {
            match Hardware::new(cfg) {
                Ok(h) => return Ok(Encoder { kind: Kind::Hardware(Box::new(h)), cfg, hardware_failed: false }),
                Err(e) => tracing::info!(reason = %e, "using the software encoder"),
            }
        }
        Ok(Encoder { kind: Kind::Software(Box::new(Software::new(cfg)?)), cfg, hardware_failed: true })
    }

    pub fn update(&mut self, cfg: StreamConfig) -> Result<(), String> {
        if cfg == self.cfg {
            return Ok(());
        }
        let live = match &mut self.kind {
            Kind::Hardware(h) => h.update(cfg),
            Kind::Software(s) => s.update(cfg),
        };
        if live {
            self.cfg = cfg;
        } else {
            *self = Encoder::new(cfg, !self.hardware_failed)?;
        }
        Ok(())
    }

    pub fn encode(&mut self, f: &Nv12, key: bool) -> Result<Vec<Packet>, String> {
        if let Kind::Hardware(h) = &mut self.kind {
            match h.encode(f, key) {
                Ok(p) => return Ok(p),
                Err(e) => {
                    tracing::warn!(error = %e, "hardware encoder failed; switching to software");
                    *self = Encoder::new(self.cfg, false)?;
                }
            }
        }
        match &mut self.kind {
            Kind::Software(s) => Ok(s.encode(f, key)?.into_iter().collect()),
            Kind::Hardware(_) => Ok(vec![]),
        }
    }
}
