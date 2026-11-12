# Extendo

Turn any device with a browser (Surface Go, iPad, a Linux laptop…) into an extra monitor for your
Mac. Extendo creates virtual displays on macOS and streams each one over your LAN with
hardware H.264 + WebRTC at low latency.

- Apple Silicon, macOS 15. Personal app: plain `.app` / `.dmg`, no updater, no analytics.
- Viewer: any modern browser, no install. `http://<mac-ip>:8737/d/<display-id>`

## Install

1. Open `Extendo.dmg`, drag **Extendo** into **Applications**.
2. First open: the app is self-signed, so macOS blocks it. Either
   - right-click Extendo → **Open** → **Open**, or
   - System Settings → Privacy & Security → scroll down → **Open Anyway**, or
   - `xattr -dr com.apple.quarantine /Applications/Extendo.app`
3. Grant **Screen Recording**: the app shows a banner → *Request permission* → enable Extendo in
   System Settings → Privacy & Security → Screen & System Audio Recording → quit & reopen.
4. If macOS asks to let Extendo find devices on the **local network**, click **Allow**.

## Use

1. Create a virtual display (e.g. *Surface Go 3:2*). It appears in System Settings → Displays;
   arrange it there like a real monitor.
2. On the other device open the URL shown (or scan the QR).
3. Double-click / double-tap = fullscreen. `S` = stats overlay, `F` = fullscreen. On touch devices
   tap once to show the buttons (Fullscreen / Stats / Match this device).
4. If the device's shape differs from the display, **Match this device** appears (in the viewer and
   in the Mac app). One click resizes the virtual display to the device's screen; Extendo remembers
   it for that device.

Quality presets per display: Low Network (720p30, 2 Mbps), Balanced (1080p30, 5 Mbps),
Smooth (1080p60, 8 Mbps) or Custom (scale, fps 15–60, 1–20 Mbps, keyframe interval). Adaptive mode
lowers bitrate → resolution/fps on packet loss or high RTT and recovers automatically. All changes
apply live.

## Build

Requirements: Xcode command line tools, Rust (`rustup default stable`), Node 20+.

```sh
npm install
npm run dmg        # signs with a local self-signed identity and writes release/Extendo.dmg
npm run clean      # removes target/, node_modules/, dist/
```

`scripts/setup-signing.sh` (run automatically by `npm run dmg`) creates the "Extendo Dev"
certificate in `~/Library/Keychains/extendo-signing.keychain-db`. Keep it: signing every build
with the same certificate means macOS keeps the Screen Recording permission across rebuilds.

Tests: `cd src-tauri && cargo test` (config migrations/validation + a full WebRTC loopback test).

Layout: `src-tauri/native/bridge.m` (virtual displays, ScreenCaptureKit, VideoToolbox),
`src-tauri/src/` (server, WebRTC peers, per-display streamer + adaptive control, config, logs),
`viewer/` (single-file viewer page), `src/` (Mac UI). Design notes: [PLAN.md](PLAN.md).

## Files

- Config: `~/Library/Application Support/com.extendo.app/config.json` (versioned; a corrupt file
  is renamed to `config.corrupt-<time>.json` and defaults are used)
- Logs: `~/Library/Logs/Extendo/extendo.log` (JSON lines, rotated, max ~5 MB)

## Troubleshooting

**Black screen / "Waiting for Screen Recording permission"** – grant the permission (Install step 3)
and restart Extendo. If you rebuilt with a different signature, toggle Extendo off/on in that list.

**Viewer can't connect** – Mac and device must be on the same network (guest WiFi often isolates
clients). Allow Extendo in macOS Firewall / Local Network prompts. Try the IP URL instead of
`.local`. Port in use? Extendo picks the next free port and shows it.

**Laggy on the Surface Go (2.4 GHz WiFi)**
- Disable WiFi power saving (biggest win):
  `sudo iw dev wlan0 set power_save off`; permanently with NetworkManager:
  `/etc/NetworkManager/conf.d/wifi-powersave.conf` → `[connection]` `wifi.powersave = 2`
- Use the *Low Network* preset or Custom with a lower scale; keep Adaptive on.
- Prefer 5 GHz if the router supports it, and put the Mac on Ethernet if possible.
- Press `S` in the viewer: if `decoder` is a software decoder (e.g. libavcodec/OpenH264) and
  decode time is > 10 ms, enable hardware decoding:
  - Chromium: `chromium --enable-features=AcceleratedVideoDecodeLinuxGL,VaapiVideoDecoder --ignore-gpu-blocklist`
    and install `intel-media-driver` (HD 615 → `LIBVA_DRIVER_NAME=iHD`). Check `chrome://gpu`.
  - Firefox: `about:config` → `media.ffmpeg.vaapi.enabled = true`, `media.webrtc.hw.h264.enabled = true`.

**Screen sleeps on the viewer** – the Wake Lock API only works on HTTPS, so on plain HTTP it may be
unavailable. KDE: System Settings → Power Management → disable screen dimming/sleep while on AC,
or run `systemd-inhibit --what=idle sleep infinity`. iPad: Settings → Display & Brightness →
Auto-Lock → Never while using it.

**Black bars at the sides** – the browser's tabs/address bar take height, so a 3:2 picture no
longer fits a 3:2 screen. Tap **Fullscreen** (shown after connecting; also double-click or `F`).
For a permanent "monitor" window on the Surface:
`chromium --app=http://<mac-ip>:8737/d/<id> --start-fullscreen` (or `--kiosk`), or in Firefox press F11.

**iPad Safari** – add the page to the Home Screen for a chrome-less fullscreen view; double-tap
toggles fullscreen.

**Ghost display after a crash** – can't happen: virtual displays belong to the Extendo process and
macOS removes them when it exits for any reason.
