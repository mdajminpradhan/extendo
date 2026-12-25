//! H.264 helpers and the software encoder (OpenH264), used when no hardware encoder works.
use super::convert::Nv12;
use super::StreamConfig;
use openh264::encoder::{BitRate, Encoder, EncoderConfig, FrameRate, IntraFramePeriod, Profile, RateControlMode, SpsPpsStrategy, UsageType, VuiConfig};
use openh264::formats::YUVSlices;
use openh264::OpenH264API;

pub struct Packet {
    /// Annex-B access unit. Keyframes always start with SPS and PPS.
    pub data: Vec<u8>,
    pub key: bool,
}

/// NAL units of an Annex-B stream, without their start codes.
pub fn nals(data: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            starts.push((i, i + 3));
            i += 3;
        } else {
            i += 1;
        }
    }
    (0..starts.len())
        .map(|k| {
            let end = starts.get(k + 1).map_or(data.len(), |n| n.0);
            let mut n = &data[starts[k].1..end];
            // A 4-byte start code leaves its leading zero on the previous unit.
            while n.last() == Some(&0) {
                n = &n[..n.len() - 1];
            }
            n
        })
        .filter(|n| !n.is_empty())
        .collect()
}

/// Turns raw encoder output into packets: finds keyframes and makes sure they carry SPS/PPS.
#[derive(Default)]
pub struct Packetizer {
    sps: Vec<u8>,
    pps: Vec<u8>,
}

impl Packetizer {
    /// Learn SPS/PPS that an encoder only hands out separately.
    pub fn learn(&mut self, data: &[u8]) {
        for n in nals(data) {
            match n[0] & 0x1f {
                7 => self.sps = n.to_vec(),
                8 => self.pps = n.to_vec(),
                _ => {}
            }
        }
    }

    pub fn packet(&mut self, raw: &[u8]) -> Option<Packet> {
        self.learn(raw);
        let units = nals(raw);
        let has = |t: u8| units.iter().any(|n| n[0] & 0x1f == t);
        let key = has(5);
        if !key && !has(1) {
            return None; // parameter sets or SEI only
        }
        let mut data = Vec::with_capacity(raw.len() + 64);
        let mut put = |n: &[u8]| {
            data.extend_from_slice(&[0, 0, 0, 1]);
            data.extend_from_slice(n);
        };
        if key {
            put(&self.sps);
            put(&self.pps);
        }
        // Access unit delimiters and filler only cost bandwidth.
        units.iter().filter(|n| !matches!(n[0] & 0x1f, 7 | 8 | 9 | 12)).for_each(|n| put(n));
        Some(Packet { data, key })
    }
}

pub struct Software {
    enc: Encoder,
    cfg: StreamConfig,
    packets: Packetizer,
    u: Vec<u8>,
    v: Vec<u8>,
}

impl Software {
    pub fn new(cfg: StreamConfig) -> Result<Self, String> {
        let threads = std::thread::available_parallelism().map_or(2, |n| n.get()).clamp(1, 4) as u16;
        let c = EncoderConfig::new()
            .bitrate(BitRate::from_bps(cfg.bitrate_bps))
            .max_frame_rate(FrameRate::from_hz(cfg.fps as f32))
            .usage_type(UsageType::ScreenContentRealTime)
            .rate_control_mode(RateControlMode::Bitrate)
            .sps_pps_strategy(SpsPpsStrategy::ConstantId)
            .profile(if cfg.high_profile { Profile::High } else { Profile::Baseline })
            .intra_frame_period(IntraFramePeriod::from_num_frames(cfg.keyframe_interval_s * cfg.fps))
            // Dropped frames would look like stutter; the bitrate target is enough.
            .skip_frames(false)
            .scene_change_detect(false)
            .num_threads(threads)
            .vui(VuiConfig::bt709());
        let enc = Encoder::with_api_config(OpenH264API::from_source(), c).map_err(|e| format!("software encoder: {e}"))?;
        Ok(Software { enc, cfg, packets: Packetizer::default(), u: vec![], v: vec![] })
    }

    /// Change the bitrate without a restart. False if a new encoder is needed.
    pub fn update(&mut self, cfg: StreamConfig) -> bool {
        let mut same = cfg;
        same.bitrate_bps = self.cfg.bitrate_bps;
        if same != self.cfg {
            return false;
        }
        let mut b = openh264_sys2::SBitrateInfo { iLayer: openh264_sys2::SPATIAL_LAYER_ALL, iBitrate: cfg.bitrate_bps as i32 };
        let r = unsafe { self.enc.raw_api().set_option(openh264_sys2::ENCODER_OPTION_BITRATE, (&raw mut b).cast()) };
        self.cfg = cfg;
        r == 0
    }

    pub fn encode(&mut self, f: &Nv12, key: bool) -> Result<Option<Packet>, String> {
        let n = f.w * f.h / 4;
        self.u.resize(n, 0);
        self.v.resize(n, 0);
        for ((uv, u), v) in f.uv.chunks_exact(2).zip(&mut self.u).zip(&mut self.v) {
            (*u, *v) = (uv[0], uv[1]);
        }
        if key {
            self.enc.force_intra_frame();
        }
        let src = YUVSlices::new((&f.y, &self.u, &self.v), (f.w, f.h), (f.w, f.w / 2, f.w / 2));
        let raw = self.enc.encode(&src).map_err(|e| format!("software encoder: {e}"))?.to_vec();
        Ok(self.packets.packet(&raw))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> StreamConfig {
        StreamConfig { width: 640, height: 400, fps: 30, bitrate_bps: 2_000_000, keyframe_interval_s: 0, high_profile: false }
    }

    #[test]
    fn splits_both_start_codes() {
        let d = [0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 3, 0, 0, 0, 1, 0x65, 4];
        assert_eq!(nals(&d), vec![&[0x67, 1, 2][..], &[0x68, 3], &[0x65, 4]]);
        assert!(nals(&[0, 0]).is_empty());
    }

    #[test]
    fn keyframes_get_parameter_sets() {
        let mut p = Packetizer::default();
        assert!(p.packet(&[0, 0, 0, 1, 0x67, 9, 0, 0, 0, 1, 0x68, 8]).is_none());
        let k = p.packet(&[0, 0, 0, 1, 0x09, 0x10, 0, 0, 0, 1, 0x65, 4]).unwrap();
        assert!(k.key);
        assert_eq!(nals(&k.data).iter().map(|n| n[0]).collect::<Vec<_>>(), [0x67, 0x68, 0x65]);
        assert!(!p.packet(&[0, 0, 1, 0x41, 4]).unwrap().key);
    }

    #[test]
    fn software_encoder_forces_keyframes_and_changes_bitrate() {
        for high in [false, true] {
            let mut c = cfg();
            c.high_profile = high;
            let mut e = Software::new(c).unwrap();
            let mut f = Nv12::default();
            f.resize(640, 400);
            assert!(e.encode(&f, false).unwrap().unwrap().key, "first frame");
            for i in 0..5 {
                f.y[i * 700] = 200;
                assert!(!e.encode(&f, false).unwrap().unwrap().key);
            }
            assert!(e.encode(&f, true).unwrap().unwrap().key, "forced");
            c.bitrate_bps = 1_000_000;
            assert!(e.update(c));
            assert!(!e.encode(&f, false).unwrap().unwrap().key, "bitrate change must not restart");
            c.width = 320;
            assert!(!e.update(c));
        }
    }
}
