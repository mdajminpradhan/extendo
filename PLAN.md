# Extendo — Plan

A personal macOS app (Apple Silicon M1, macOS 15.8 only) that creates virtual displays and streams
each one over the LAN to a browser, so other devices act as extra monitors. Primary viewer: Surface
Go 2 (Pentium 4425Y / HD 615, Arch + KDE, Chromium/Firefox) on weak 2.4 GHz WiFi. Also iPad Safari
and any modern browser.

Priority order: **latency > robustness on weak WiFi > image quality > features > footprint**.

---

## 1. Architecture

```
┌──────────────────────────── Extendo.app (single process) ─────────────────────────────┐
│                                                                                        │
│  Frontend (vanilla TS, Tauri webview)        Rust core (tokio)                         │
│  ─ display list / quality / stats / QR  ◄──► ─ AppState, config (JSON, versioned)      │
│                 Tauri commands + events      ─ HTTP + WS server (axum)  :port          │
│                                              ─ WebRTC peers (str0m, sans-IO, 1 UDP     │
│                                                socket per peer, host candidates only)  │
│                                              ─ adaptive controller (per display)       │
│                                              ─ size-capped rotating log                │
│                        C ABI (@_cdecl)  ▲                                              │
│  Swift bridge (static lib, built by build.rs)                                          │
│  ─ VirtualDisplayManager  (private CGVirtualDisplay*)                                  │
│  ─ CaptureEncoder per display: SCStream → CVPixelBuffer (NV12, GPU-scaled)             │
│                               → VTCompressionSession (HW H.264) → Annex-B NALs ──► Rust│
│  ─ Permissions (CGPreflight/RequestScreenCaptureAccess), SMAppService (login item)    │
└────────────────────────────────────────────────────────────────────────────────────────┘
          │ HTTP GET /d/<id> (single viewer.html)   WS /ws/<id> (signaling + control)
          ▼ UDP (SRTP, H.264 RTP)
   Browser viewer: <video playsinline>, RTCPeerConnection recv-only, stats overlay
```

### Data path for one display
1. **Capture** — `SCStream` filtered to one `SCDisplay`. `SCStreamConfiguration.width/height` set to
   the *encode* resolution so scaling happens on the GPU, `pixelFormat = 420v` (NV12, encoder-native,
   no conversion), `minimumFrameInterval = 1/fps`, `queueDepth = 3`, `showsCursor = true`.
   SCK only emits frames on change, so a static desktop costs ~0 bandwidth.
2. **Encode** — `VTCompressionSession` with `kVTVideoEncoderSpecification_EnableLowLatencyRateControl`
   + `RequireHardwareAcceleratedVideoEncoder`, `RealTime = true`, `AllowFrameReordering = false`
   (no B-frames), `MaxKeyFrameInterval` from settings, `AverageBitRate` + `DataRateLimits`,
   `ExpectedFrameRate`. Profile = Constrained Baseline or Constrained High, chosen by SDP negotiation
   (see §2). Force-keyframe on PLI/FIR and on new viewer join. Bitrate/fps changes are applied live
   via `VTSessionSetProperty`; resolution change = reconfigure SCStream (`updateConfiguration`) and
   recreate the VT session (sub-100 ms, followed by a keyframe).
3. **Bridge** — Swift calls a Rust callback with `(display_id, ptr, len, pts, is_keyframe)`. One copy
   into a `Bytes`, pushed to a bounded channel (capacity 2, **drop-oldest** — never queue latency).
4. **Transport** — `str0m` writes H.264 RTP (packetization-mode=1) per peer; NACK retransmission,
   RTCP SR/RR, TWCC, and its built-in bandwidth estimator feed the adaptive controller.
   SDP includes the `playout-delay` header extension with min=max=0 (Chrome renders immediately).
5. **Viewer** — `RTCPeerConnection` recv-only; `receiver.jitterBufferTarget = 0` (feature-detected),
   `<video autoplay muted playsinline>`, `object-fit: contain`.

### Multiple viewers
One capture + one encoder per display, fanned out to N peers (encoding twice would double load).
Encoder bitrate = min of the viewers' estimates (the slowest viewer sets quality). A per-viewer
encoder is a possible later option but not planned.

### Signaling (WS, JSON)
`viewer → hello {deviceKey, screen {w,h,dpr,orientation}, ua}` → `server → offer` → `viewer → answer`
→ trickle not needed (host candidates are known up front, gathered from the LAN interface).
Same socket carries control: `stats` (viewer → server every 1 s), `match-available`, `match-request`,
`resize`, `bye`. WS also serves as the liveness signal for reconnect.

---

## 2. Tech choices (with justification)

### Capture / encode / transport — evaluated options
| Option | Latency | Verdict |
|---|---|---|
| **SCK → VideoToolbox HW H.264 → WebRTC (native)** | ~1 frame capture + ~3–8 ms encode + network + decode | **Chosen.** Full control of encoder (no B-frames, low-latency RC, live bitrate), zero CPU copies, UDP with NACK/PLI handles loss gracefully. |
| WKWebView `getDisplayMedia` | Browser's WebRTC stack | **Rejected as fallback.** WKWebView on macOS does not expose `getDisplayMedia` for embedded apps reliably, cannot target a specific display programmatically (needs a user picker each time), and gives no encoder control. |
| SCK → VT → WebSocket → WebCodecs/MSE | Similar on clean link; TCP head-of-line blocking spikes on loss | **Kept as optional fallback (M9, only if WebRTC proves unworkable on a viewer).** Reuses the same encoder output; WebCodecs `VideoDecoder` exists in Chromium, Firefox 130+, Safari 16.4+. Bad on lossy 2.4 GHz, which is why it isn't primary. |

### WebRTC library: `str0m` instead of `webrtc-rs`
The brief prefers webrtc-rs; I recommend **str0m** and want your sign-off on this deviation:
- webrtc-rs (`webrtc` 0.x) is in maintenance mode while its authors rewrite it; it has no built-in
  sender bandwidth estimation, so adaptive mode would be fully hand-rolled. It is also large
  (many crates, slow builds, bigger binary).
- str0m is actively maintained, sans-IO (fits our tokio loop cleanly), has TWCC + a built-in BWE,
  NACK/RTX, PLI/FIR, H.264 packetization, and is noticeably smaller.
- Risk: DTLS backend. str0m uses OpenSSL (vendored, statically linked) unless a pure-Rust/Apple
  crypto backend is available in the current release — verified in the M3 spike; either is fine.
- If str0m blocks something in the spike, fall back to webrtc-rs with a hand-written RTCP-RR-based
  controller. Decision recorded in the M3 commit.

### H.264 profile & viewer compatibility
Offer both `profile-level-id=640c34` (Constrained High) and `42e034` (Constrained Baseline), take
what the browser answers first. Constrained High (CABAC) saves ~10–15 % bits at equal quality —
valuable on 2.4 GHz — and has no B-frames so latency is identical. Firefox on Linux may only take
baseline (OpenH264); negotiation handles that automatically.

### App shell & bridge
- **Tauri v2** + **vanilla TypeScript** (no Svelte, no UI lib) built with Vite.
- **Swift static library** (Swift Package in `native/`) compiled by `build.rs` with `swift build -c
  release --arch arm64`, exposed via `@_cdecl` C functions + a small C header. No `swift-rs` crate:
  the surface is ~15 functions, hand-written FFI is smaller and clearer.
  Private `CGVirtualDisplay*` classes are declared in an Obj-C header inside the package (same
  approach as DeskPad), imported into Swift through a module map.

### Virtual displays
- `CGVirtualDisplayDescriptor` (name, vendor/product IDs, **serial = stable per-display number** so
  macOS remembers arrangement and color profile across launches), `maxPixelsWide/High`, physical size
  (for correct DPI), `CGVirtualDisplaySettings.hiDPI`, `CGVirtualDisplayMode(w, h, refresh)`.
- HiDPI on: framebuffer = 2× logical (e.g. logical 1800×1200 → 3600×2400 backing). Capture is
  GPU-scaled down to the encode resolution, so HiDPI costs nothing on the wire.
- Mode changes (incl. "Match this device") go through `applySettings` — no recreate, arrangement kept.
- **Teardown**: virtual displays are owned by the creating process; the WindowServer removes them
  when the process dies (including `panic = "abort"` / crash / force quit). On clean quit we release
  them explicitly first. So ghost displays aren't possible by design; verified in M1 with `kill -9`.
- Presets: 16:9 (1920×1080, 2560×1440), 16:10 (1920×1200, 2560×1600), Surface Go 3:2 (1800×1200,
  native 1920×1280), iPad 4:3 (2048×1536 / 2360×1640), Custom.

### Quality model (per display, all live)
| Preset | Encode res | fps | Bitrate |
|---|---|---|---|
| Low Network | 720p (scaled from display) | 30 | ~2 Mbps |
| Balanced | 1080p | 30 | ~5 Mbps |
| Smooth | 1080p | 60 | ~8 Mbps |
| Custom | scale 25–100 % | 15–60 | 1–20 Mbps, keyframe interval, degradation pref |

"1080p" means "scale so the long side ≈ 1920 keeping the display's aspect".
**Adaptive mode** (default on): every 500 ms, take str0m BWE estimate + loss fraction + RTT from
RTCP/viewer stats. Loss > 5 % or RTT > 150 ms → cut bitrate 25 %. Bitrate floor reached → step down
resolution scale (or fps, per degradation preference). Clean for 5 s → +10 % bitrate, step back up
toward the preset's ceiling. Hysteresis so it doesn't oscillate. Current reason is surfaced in the UI
as `qualityLimitationReason` (`bandwidth` / `cpu` / `none`), mirroring the WebRTC stat name.

Note: `contentHint = "motion"` only exists on browser-side *sender* tracks; our sender is native, so
the equivalent is the degradation preference fed to the adaptive controller.

### "Match this device"
Viewer sends screen size × devicePixelRatio and orientation on hello and on resize/rotate. If the
aspect differs from the display by > 2 %, both the Mac UI and the viewer show **Match this device**.
Click → display gets a mode at the viewer's native pixels (HiDPI on: logical = native / 2, or /dpr
rounded to an even number). Stored per `deviceKey` (random id in viewer localStorage) → on the next
connect from that device the stored mode is applied automatically (toggle-able in UI).

### Persistence
`~/Library/Application Support/com.extendo.app/config.json`
`{ "version": N, "general": {...}, "displays": [...], "devices": {deviceKey: {...}} }`.
Load → parse → run migrations `v1→v2→…` → validate (ranges, enums, unique IDs) → on any failure
rename the bad file to `config.corrupt-<ts>.json`, use defaults, show a UI warning.
Writes are atomic (write temp + rename), debounced 500 ms.

### Logging
`tracing` + JSON lines to `~/Library/Logs/Extendo/extendo.log`, custom writer that rotates at
1 MB and keeps 4 old files (≤ 5 MB total). Errors also emitted as Tauri events → toast in UI.

---

## 3. Dependencies (each justified)

**Rust**
| Crate | Why |
|---|---|
| `tauri` (v2) | App shell, tray, window, IPC. Brings `tokio`, `serde`, `serde_json` already. |
| `tokio` | Async runtime (already in tree via Tauri); UDP sockets, timers. |
| `serde`, `serde_json` | Config + signaling messages (already in tree). |
| `axum` (features: `ws`, `tokio`, `http1` only) | HTTP + WebSocket on the same port, small with default features off. |
| `str0m` | WebRTC (see §2). |
| `tracing`, `tracing-subscriber` (`json`, `fmt`) | Structured logs; rotation writer is hand-written (~60 lines) instead of `tracing-appender`, which rotates by time, not size. |
| `qrcode` (default features off, svg only) | QR for viewer URLs; ~no transitive deps. |
| `if-addrs` | LAN IPv4 enumeration (tiny). Polled every 5 s for IP changes. |

No `uuid`/`rand` crate: IDs from `getrandom` already in the tree, or Swift `UUID()` via the bridge.
No `tauri-plugin-autostart`: `SMAppService.mainApp.register()` via the Swift bridge is 5 lines.

**npm**
| Package | Why |
|---|---|
| `@tauri-apps/api` | IPC from the Mac UI. |
| `@tauri-apps/cli` (dev) | Build tooling. |
| `typescript`, `vite` (dev) | Compile/bundle the Mac UI. |

Viewer page: `viewer/viewer.ts` compiled by `tsc` and inlined into one `viewer.html` at build time
(`include_str!`), served by Rust. Zero runtime deps, no CDN, works offline.

**Build footprint**: `[profile.release] opt-level="s", lto=true, codegen-units=1, strip=true,
panic="abort"`, target `aarch64-apple-darwin` only. Plain `.app` (no updater, analytics, DMG
optional). `scripts/clean.sh` removes `src-tauri/target`, `native/.build`, `node_modules`, `dist`.

---

## 4. Viewer page (single HTML, ~15 KB)
- Fullscreen `<video>`, black background, `object-fit: contain`; adapts to orientation changes.
- Double-click / double-tap → fullscreen (`requestFullscreen`, fallback `video.webkitEnterFullscreen`
  on iPad Safari; `playsinline` so it doesn't auto-fullscreen).
- `navigator.wakeLock.request('screen')`, re-acquired on `visibilitychange`.
- Cursor hidden after 2 s idle. `touch-action: none`, `user-scalable=no`, `overscroll-behavior: none`
  + `gesturestart` preventDefault to kill pinch-zoom / bounce on iPad.
- Reconnect: exponential backoff 0.5 s → 8 s with jitter, on WS close, ICE `failed`/`disconnected` > 3 s,
  or no frames for 5 s. Status overlay ("Reconnecting…", "Mac locked", "Display removed").
- `S` toggles stats overlay (1 Hz `getStats()`): fps, bitrate, RTT, packet loss %, framesDropped,
  decode time/frame, jitter buffer delay, resolution, codec/profile, decoder implementation
  (shows whether HW decode is active — important for the Surface).
- "Match this device" button when offered.

## 5. Mac app UI
- Tray (menu bar) icon: display list with on/off, copy URL, open window, quit.
- Main window: LAN IP + port (live-updates on IP change); per display card: name, resolution,
  refresh, HiDPI, status (idle / streaming N viewers / error), viewer URL + QR, start/stop, quality
  preset/custom controls, live sender stats (fps, bitrate, encode time, RTT, loss,
  qualityLimitationReason, per-viewer rows). "Stream a real display" adds physical displays too.
- Settings: port, launch at login, recreate displays on launch, adaptive default.
- Permission screen: if Screen Recording isn't granted, explain + button that opens
  System Settings → Privacy & Security → Screen & System Audio Recording.

## 6. Reliability matrix
| Situation | Handling |
|---|---|
| Screen Recording not granted | Preflight on launch; blocking explainer screen; re-check when app re-activates. |
| Port in use | Try configured port, then next 10; surface the actual port + warning. |
| Display sleep / screen lock | SCK stops delivering frames → viewer keeps last frame, shows "Mac asleep/locked"; on wake force keyframe. |
| Viewer disconnect | Peer dropped after ICE fail / WS close; encoder stops when 0 viewers (saves power). |
| Multiple viewers | Shared encoder fan-out (§1). |
| Mac app restart / WiFi drop | Viewer auto-reconnect with backoff; display IDs are stable so URLs keep working. |
| IP change | 5 s poll; UI + QR update; viewer reconnects by hostname-less URL so user must re-open only if IP changed — mitigation: also advertise `http://<hostname>.local:<port>` (mDNS works on Arch with `nss-mdns`/Avahi and on iPad). |
| Crash | Displays vanish with the process (§2); config written atomically. |

---

## 7. Risks
1. **Private API** — `CGVirtualDisplay` is undocumented; fine on pinned macOS 15.8. Mitigated by
   following DeskPad's proven declarations.
2. **TCC + ad-hoc signing** — every rebuild with an ad-hoc signature resets Screen Recording
   permission. Mitigation: sign with a stable self-signed local certificate ("Extendo Dev") created
   once in Keychain; documented in README. macOS 15 also shows a periodic "still allow recording?"
   prompt — unavoidable for non-notarized apps, documented.
3. **Surface Go 2 decode** — HD 615 can HW-decode H.264 via VA-API, but browser WebRTC paths often
   fall back to software: Chromium on Linux needs VA-API flags and still may not use it for WebRTC;
   Firefox may use OpenH264 (software). Software decode of 1080p30 on a 4425Y is borderline. M4
   measures it on the real device (stats overlay shows decoder implementation) and README documents
   the flags/prefs that work. Fallbacks: lower encode resolution (the Low Network preset), or the
   WebCodecs path, which uses the media HW decoder more reliably in Chromium.
4. **Weak 2.4 GHz** — burst loss + Linux WiFi power-save add 50–200 ms spikes. Mitigation: NACK,
   adaptive bitrate, small keyframes (long GOP + PLI on demand), README tip to disable power save
   (`iw dev wlan0 set power_save off`, NetworkManager `wifi.powersave = 2`).
5. **str0m vs webrtc-rs** — deviation from brief; spike in M3 with explicit fallback.
6. **Browser latency knobs vary** — `jitterBufferTarget` (Chromium yes, Firefox partial, Safari no),
   `playout-delay` honored by Chromium only. Feature-detect; Safari/Firefox are still ~1–2 frames.
7. **Safari autoplay/fullscreen quirks on iPad** — muted autoplay + playsinline + user-gesture
   fullscreen; tested manually on iPad.

Targets (measured with an on-screen ms clock filmed side by side): glass-to-glass **≤ 60 ms** on
good WiFi at 1080p60, **≤ 120 ms** on the Surface over 2.4 GHz at Balanced.

---

## 8. Milestones (each = commit + push to private GitHub repo `extendo`)
- **M0 Scaffold** — `rustup default stable` (no default toolchain is set on this Mac yet), Tauri v2 +
  vanilla TS, Swift package wired into `build.rs`, release profile, `scripts/clean.sh`, git init,
  `gh repo create extendo --private`.
- **M1 Virtual displays** — create/remove/modes/HiDPI via bridge, presets, config v1 with
  validation + migration scaffold, recreate-on-launch, `kill -9` ghost test.
- **M2 Capture + encode** — SCStream → VT H.264 per display, dump to `.h264` and measure encode
  latency; permission flow.
- **M3 WebRTC streaming** — axum HTTP/WS, str0m peer, minimal viewer, one display → one viewer,
  first latency measurement. str0m/webrtc-rs decision final here.
- **M4 Viewer page complete** — fullscreen/iPad fallbacks, wake lock, cursor hide, reconnect, stats
  overlay, auto-fit; tested on Surface (Chromium + Firefox) and iPad.
- **M5 Quality** — presets/custom, live changes, adaptive controller, sender stats + reason.
- **M6 Multi** — multiple displays, multiple viewers, real displays, Match this device + per-device memory.
- **M7 Mac UI** — tray, QR, IP change handling, mDNS URL, launch at login, error toasts.
- **M8 Reliability & docs** — sleep/lock, port in use, log rotation, README (setup, build, signing,
  troubleshooting, Linux WiFi power-save, browser HW-decode flags).
- **M9 (optional)** — WebSocket + WebCodecs fallback transport, only if a target browser can't do
  WebRTC H.264 acceptably.

## Out of scope
Input forwarding (touch/mouse from viewer back to Mac), audio, internet/remote access, other
platforms, Intel Macs, other macOS versions.

---

## Decisions (made during implementation; these override anything above)

1. **Objective-C bridge instead of Swift.** The private `CGVirtualDisplay*` classes need an
   Obj-C header anyway, and a single `bridge.m` compiled by the `cc` crate avoids linking the Swift
   runtime/toolchain paths into a Rust binary. ScreenCaptureKit, VideoToolbox and SMAppService are
   all used directly from Obj-C. Build dep added: `cc` (compiles one file).
2. **str0m 0.25 with the `apple-crypto` backend** (DTLS via dimpl + Apple CryptoKit): no OpenSSL,
   no aws-lc, smallest footprint. Verified by an in-repo end-to-end test (`peer::tests`) where a
   str0m client plays the browser over real UDP: ICE → DTLS → SRTP → H.264 frames received.
3. **Virtual displays are created on a private serial queue**, not the main queue, so Tauri commands
   never deadlock the UI thread. After `applySettings`, the matching HiDPI mode ("looks like W×H"
   backed by 2W×2H pixels) is selected explicitly with `CGConfigureDisplayWithDisplayMode`.
   Verified on this Mac: 1800×1200 HiDPI → 3600×2400 backing; live resize to 1440×960 works;
   destroy removes the display. Larger modes than the creation size trigger a recreate with the
   same serial (macOS keeps the arrangement).
4. **H.264 profile negotiation**: we register Constrained Baseline (42e01f), Constrained High
   (640c1f) *and* High (64001f) — current Chromium advertises plain High instead of 640c.
   A Constrained High bitstream is valid High. The encoder uses High only if *every* viewer of
   that display accepts it, else Constrained Baseline. Encoder output verified: SPS
   `42 c0` (Constrained Baseline) / `64 0c` (Constrained High), ~8 ms per 1920×1280 frame.
5. **Static desktop**: ScreenCaptureKit only delivers changed frames, so a keyframe request
   re-encodes the last captured frame. New viewers therefore get a picture immediately.
6. **Shared encoder per display, `broadcast` channel of 4 frames**: a slow viewer lags, skips
   to the next keyframe (requests one) instead of building latency.
7. **Adaptive (revised after first real test)**: str0m BWE is disabled — its pacer throttled sending to an estimate that never grew on a mostly-static desktop (0.1 Mbps → 386 ms RTT, picture dropped to 768×512). Adaptive now uses RTCP loss (> 5 %) and RTT rise over a slowly-tracked baseline (> 2× + 150 ms), needs 1 s of sustained congestion, cuts bitrate 20 % per 1.5 s to a 40 % floor, and only then (after 3 s at the floor) steps resolution/fps. Recovery restores resolution first, then bitrate.
   `can_probe`) → −25 % bitrate on congestion (loss > 5 %, RTT > 150 ms, or BWE < 60 % of
   target), floor at 35 % of the preset, then step resolution (85/70/55/40 %) or framerate
   (45/30/20/15) per degradation preference; recover +10 % every 2 s after 4 s clean.
8. **Viewer served over plain HTTP.** `RTCPeerConnection` works on insecure origins in all target
   browsers, but the **Wake Lock API does not** (secure context only). Wake Lock is used where
   available; otherwise a playing `<video>` keeps Chromium/Safari awake. README documents
   per-OS "don't sleep" settings for the Surface. HTTPS with a self-signed cert was rejected:
   certificate warnings on every device are worse than the wake-lock gap.
9. **"Match this device"** uses the viewer's CSS-pixel screen size (oriented) as the logical size
   with HiDPI on, so the virtual display looks exactly as large as the device's own UI and is
   rendered at the device's native pixel density (e.g. iPad 1180×820 → 2360×1640 backing).
   Remembered per random device key (viewer localStorage) and auto-applied on reconnect.
10. **Signing**: a stable self-signed "Extendo Dev" code-signing certificate in a dedicated
    keychain (`scripts/setup-signing.sh`). An ad-hoc signature changes every build, which resets
    the Screen Recording permission; a fixed certificate keeps the designated requirement
    (`identifier "com.extendo.app" and certificate leaf = H"…"`) stable.
11. **DMG** is built with `hdiutil` (app + /Applications link) instead of Tauri's Finder-scripted
    DMG bundler, which needs GUI automation.
12. **Mac UI**: vanilla TS, amber theme on a pure starfield (no panel fills or glows) (one canvas, ~30 fps, paused
    when hidden, respects reduced motion). `?demo` in a plain browser shows sample data.
13. **Not verified on this machine**: real capture (needs the user to grant Screen Recording to
    Extendo) and real browsers on the Surface/iPad (no second device here; headless Chromium on
    macOS gathers no ICE candidates without Local Network permission).
14. **Static-frame refinement**: when the screen stops changing, the last frame is re-encoded up
    to 4 times (every 200 ms) so text sharpens instead of freezing on a soft motion frame.
