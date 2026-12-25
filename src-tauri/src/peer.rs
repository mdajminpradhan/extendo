//! One WebRTC peer (str0m) per viewer: host candidate on the LAN interface, H.264 send-only.
use crate::streamer::{Ctrl, Frame};
use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};
use str0m::change::SdpOffer;
use str0m::format::Codec;
use str0m::media::{MediaTime, Mid};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc, RtcConfig};
use tokio::net::UdpSocket;
use tokio::sync::{broadcast, mpsc};
use tracing::{debug, info, warn};

const PROFILE_BASELINE: u32 = 0x42e01f;
const PROFILE_CONSTRAINED_HIGH: u32 = 0x640c1f;
// Chromium advertises plain High (6400xx); our Constrained High stream is a valid High stream.
const PROFILE_HIGH: u32 = 0x64001f;

pub struct NewPeer {
    pub rtc: Rtc,
    pub socket: UdpSocket,
    pub answer: String,
    /// Viewer accepts Constrained High.
    pub high: bool,
}

/// Accept the browser's offer. `local_ip` is our address on the viewer's network.
pub async fn create(local_ip: IpAddr, offer_sdp: &str) -> Result<NewPeer, String> {
    let offer = SdpOffer::from_sdp_string(offer_sdp).map_err(|e| format!("bad offer: {e}"))?;
    let high = offer_sdp.lines().any(|l| (l.contains("profile-level-id=640c") || l.contains("profile-level-id=6400")) && l.contains("packetization-mode=1"));
    let mut cfg = RtcConfig::new()
        .clear_codecs()
        // No str0m BWE: its pacer throttles to the estimate, and a mostly-static desktop never
        // sends enough to grow it, so frames queued up (hundreds of ms of lag). Adaptive quality
        // runs on RTCP loss/RTT instead (see streamer::adapt).
        .set_stats_interval(Some(Duration::from_secs(1)));
    cfg.codec_config().add_h264(108.into(), Some(109.into()), true, PROFILE_BASELINE);
    cfg.codec_config().add_h264(112.into(), Some(113.into()), true, PROFILE_CONSTRAINED_HIGH);
    cfg.codec_config().add_h264(118.into(), Some(119.into()), true, PROFILE_HIGH);
    if !offer_sdp.lines().any(|l| l.starts_with("a=rtpmap:") && l.to_ascii_uppercase().contains("H264/90000")) {
        return Err("This browser can't play H.264 video. Try Chrome, Edge or Safari.".into());
    }
    let mut rtc = cfg.build(Instant::now());
    let socket = UdpSocket::bind(SocketAddr::new(local_ip, 0)).await.map_err(|e| format!("udp bind: {e}"))?;
    // A keyframe leaves as one burst of packets; the default buffer (64 KB on Windows) would drop most of it.
    let _ = socket2::SockRef::from(&socket).set_send_buffer_size(4 * 1024 * 1024);
    let addr = socket.local_addr().map_err(|e| e.to_string())?;
    let cand = Candidate::host(addr, "udp").map_err(|e| format!("candidate: {e}"))?;
    rtc.add_local_candidate(cand);
    let answer = rtc.sdp_api().accept_offer(offer).map_err(|e| format!("accept offer: {e}"))?;
    Ok(NewPeer { rtc, socket, answer: answer.to_sdp_string(), high })
}

fn pick_pt(rtc: &mut Rtc, mid: Mid, high: bool) -> Option<str0m::media::Pt> {
    let w = rtc.writer(mid)?;
    let want = if high { 0x64 } else { 0x42 };
    let h264: Vec<_> = w
        .payload_params()
        .filter(|p| p.spec().codec == Codec::H264 && p.spec().format.packetization_mode == Some(1))
        .map(|p| (p.pt(), p.spec().format.profile_level_id))
        .collect();
    h264.iter().find(|(_, pl)| pl.map(|v| v >> 16) == Some(want)).or(h264.first()).map(|(pt, _)| *pt)
}

pub async fn run(
    mut rtc: Rtc,
    socket: UdpSocket,
    peer: u64,
    peer_high: bool,
    mut frames: broadcast::Receiver<Frame>,
    ctrl: mpsc::UnboundedSender<Ctrl>,
    mut close: mpsc::Receiver<()>,
) {
    let local = socket.local_addr().ok();
    let mut buf = vec![0u8; 2000];
    let mut mid: Option<Mid> = None;
    let mut pts: [Option<str0m::media::Pt>; 2] = [None, None];
    let mut connected = false;
    let mut need_key = true;
    let mut net = (None::<u32>, None::<f32>, None::<f32>); // (bwe, loss, rtt)
    let mut report = tokio::time::interval(Duration::from_secs(1));

    'outer: loop {
        // Drain all output until the next timeout.
        let timeout = loop {
            match rtc.poll_output() {
                Ok(Output::Timeout(t)) => break t,
                Ok(Output::Transmit(t)) => {
                    if let Err(e) = socket.try_send_to(&t.contents, t.destination) {
                        if e.kind() == std::io::ErrorKind::WouldBlock {
                            let _ = tokio::time::timeout(Duration::from_millis(20), socket.send_to(&t.contents, t.destination)).await;
                        }
                    }
                }
                Ok(Output::Event(e)) => match e {
                    Event::Connected => {
                        info!(peer, "webrtc connected");
                        connected = true;
                        need_key = true;
                        let _ = ctrl.send(Ctrl::Keyframe);
                    }
                    Event::IceConnectionStateChange(IceConnectionState::Disconnected) => {
                        info!(peer, "ice disconnected");
                        break 'outer;
                    }
                    Event::MediaAdded(m) => {
                        mid = Some(m.mid);
                        pts = [pick_pt(&mut rtc, m.mid, false), pick_pt(&mut rtc, m.mid, true)];
                        debug!(peer, ?pts, "media added");
                    }
                    Event::KeyframeRequest(_) => {
                        let _ = ctrl.send(Ctrl::Keyframe);
                    }
                    Event::MediaEgressStats(s) => {
                        if let Some(l) = s.loss {
                            net.1 = Some(l);
                        }
                        if let Some(r) = s.rtt {
                            net.2 = Some(r.as_secs_f32() * 1000.0);
                        }
                    }
                    Event::PeerStats(s) => {
                        if let Some(r) = s.rtt {
                            net.2 = Some(r.as_secs_f32() * 1000.0);
                        }
                    }
                    Event::Closed => break 'outer,
                    _ => {}
                },
                Err(e) => {
                    warn!(peer, error = %e, "rtc error");
                    break 'outer;
                }
            }
        };
        if !rtc.is_alive() {
            break;
        }
        let wait = timeout.saturating_duration_since(Instant::now());

        let input = tokio::select! {
            r = socket.recv_from(&mut buf) => match r {
                Ok((n, source)) => {
                    let Some(dest) = local else { break };
                    match buf[..n].try_into() {
                        Ok(contents) => Input::Receive(Instant::now(), Receive { proto: Protocol::Udp, source, destination: dest, contents }),
                        Err(_) => continue,
                    }
                }
                // Windows reports "port closed" replies to earlier packets here; that's normal when a viewer leaves.
                Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => continue,
                Err(e) => {
                    warn!(peer, error = %e, "udp recv");
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                }
            },
            _ = tokio::time::sleep(wait) => Input::Timeout(Instant::now()),
            f = frames.recv() => {
                match f {
                    Ok(f) => {
                        let (Some(m), true) = (mid, connected) else { continue };
                        if f.high && !peer_high { need_key = true; continue; }
                        if need_key && !f.key { continue; }
                        let Some(pt) = pts[f.high as usize].or(pts[0]) else { continue };
                        need_key = false;
                        let rtp_time = MediaTime::from_90khz((f.pts_us.max(0) as u64) * 9 / 100);
                        if let Some(w) = rtc.writer(m) {
                            if let Err(e) = w.write(pt, Instant::now(), rtp_time, f.data.clone()) {
                                warn!(peer, error = %e, "write failed");
                            }
                        }
                        continue;
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        need_key = true;
                        let _ = ctrl.send(Ctrl::Keyframe);
                        continue;
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            _ = report.tick() => {
                let _ = ctrl.send(Ctrl::PeerNet { peer, bwe_kbps: net.0, loss: net.1, rtt_ms: net.2 });
                continue;
            }
            _ = close.recv() => break,
        };
        if let Err(e) = rtc.handle_input(input) {
            warn!(peer, error = %e, "handle_input");
        }
    }
    rtc.disconnect();
    info!(peer, "peer finished");
}

#[cfg(test)]
mod tests {
    use super::*;
    use str0m::media::{Direction, MediaKind};

    /// A str0m client plays the browser: offers recvonly H.264, and must receive the frames we send.
    #[tokio::test(flavor = "multi_thread")]
    async fn end_to_end_frames_arrive() {
        let _ = str0m::crypto::from_feature_flags().install_process_default();
        let mut client = RtcConfig::new().clear_codecs().enable_h264(true).build(Instant::now());
        let csock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        client.add_local_candidate(Candidate::host(csock.local_addr().unwrap(), "udp").unwrap());
        let mut api = client.sdp_api();
        api.add_media(MediaKind::Video, Direction::RecvOnly, None, None, None);
        let (offer, pending) = api.apply().unwrap();

        let p = create("127.0.0.1".parse().unwrap(), &offer.to_sdp_string()).await.unwrap();
        let answer = str0m::change::SdpAnswer::from_sdp_string(&p.answer).unwrap();
        client.sdp_api().accept_answer(pending, answer).unwrap();

        let (ftx, frx) = broadcast::channel(4);
        let (ctx, mut crx) = mpsc::unbounded_channel();
        let (_close_tx, close_rx) = mpsc::channel(1);
        tokio::spawn(run(p.rtc, p.socket, 1, p.high, frx, ctx, close_rx));

        // Feed a fake keyframe whenever the peer asks for one, plus a steady stream of frames.
        let sender = tokio::spawn(async move {
            let mut pts = 0i64;
            loop {
                tokio::time::sleep(Duration::from_millis(33)).await;
                while let Ok(m) = crx.try_recv() {
                    let _ = m;
                }
                pts += 33_333;
                // SPS/PPS/IDR-like NAL units (contents are opaque to the packetizer).
                let data: Vec<u8> = [&[0, 0, 0, 1, 0x67, 0x42, 0xe0, 0x1f][..], &[0, 0, 0, 1, 0x68, 0xce, 0x3c, 0x80], &[0, 0, 0, 1, 0x65], &[0xab; 3000]].concat();
                if ftx.send(Frame { data: data.into(), pts_us: pts, key: true, high: false }).is_err() {
                    break;
                }
            }
        });

        let mut buf = vec![0u8; 2000];
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut got = 0usize;
        while Instant::now() < deadline && got < 5 {
            let timeout = loop {
                match client.poll_output().unwrap() {
                    Output::Timeout(t) => break t,
                    Output::Transmit(t) => {
                        csock.send_to(&t.contents, t.destination).await.unwrap();
                    }
                    Output::Event(Event::MediaData(d)) => {
                        assert!(d.data.len() > 3000);
                        got += 1;
                    }
                    Output::Event(_) => {}
                }
            };
            let wait = timeout.saturating_duration_since(Instant::now()).max(Duration::from_millis(1));
            let input = tokio::select! {
                r = csock.recv_from(&mut buf) => {
                    let (n, source) = r.unwrap();
                    Input::Receive(Instant::now(), Receive { proto: Protocol::Udp, source, destination: csock.local_addr().unwrap(), contents: buf[..n].try_into().unwrap() })
                }
                _ = tokio::time::sleep(wait) => Input::Timeout(Instant::now()),
            };
            client.handle_input(input).unwrap();
        }
        sender.abort();
        assert!(got >= 5, "received {got} frames");
    }
}
