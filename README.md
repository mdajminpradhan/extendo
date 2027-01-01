<p align="center"><img src="assets/icon.svg" width="128" alt=""></p>

# Extendo

Use any device with a browser (tablet, phone, old laptop, another PC) as an extra monitor for your
Windows PC or Mac. Nothing to install on the other device: open a short address or scan a QR code.

**[extendo-web.vercel.app](https://extendo-web.vercel.app)**

[![Build](https://github.com/mdajminpradhan/extendo/actions/workflows/build.yml/badge.svg)](https://github.com/mdajminpradhan/extendo/actions/workflows/build.yml)
[![MIT license](https://img.shields.io/badge/license-MIT-e8430b)](LICENSE)
[![Windows and macOS](https://img.shields.io/badge/for-Windows%20and%20macOS-ffa11f)](#download)

![Windows on a Mac are dragged onto a tablet, a phone and an old laptop beside it](assets/demo.gif)

- Real extra monitors: your computer sees each one as a display you can drag windows to.
- Low latency over your own network: WebRTC with hardware H.264. No account, no cloud, no tracking.
- As many screens as you need, or share a screen you already have.

## Download

Version 0.2.0. Click the file for your computer, or see all [releases](../../releases).

| Your computer | File | Extra monitors | Share a real screen |
|---|---|---|---|
| Windows 10 (2004 or newer) / 11, 64-bit | [Extendo-windows-x64-setup.exe](https://github.com/mdajminpradhan/extendo/releases/download/v0.2.0/Extendo-windows-x64-setup.exe) | ✓ | ✓ |
| Windows on ARM | [Extendo-windows-arm64-setup.exe](https://github.com/mdajminpradhan/extendo/releases/download/v0.2.0/Extendo-windows-arm64-setup.exe) | ✓ | ✓ |
| Windows 10, 32-bit | [Extendo-windows-x86-setup.exe](https://github.com/mdajminpradhan/extendo/releases/download/v0.2.0/Extendo-windows-x86-setup.exe) | – | ✓ |
| Mac with Apple Silicon, macOS 13+ | [Extendo-mac-apple-silicon.dmg](https://github.com/mdajminpradhan/extendo/releases/download/v0.2.0/Extendo-mac-apple-silicon.dmg) | ✓ | ✓ |
| Mac with Intel, macOS 13+ | [Extendo-mac-intel.dmg](https://github.com/mdajminpradhan/extendo/releases/download/v0.2.0/Extendo-mac-intel.dmg) | ✓ | ✓ |

32-bit Windows has no support for the kind of display driver Extendo uses.

### Windows

Run the installer. Windows SmartScreen warns because the app has no paid code-signing certificate:
choose **More info → Run anyway**. The installer also sets up

- the virtual display driver, built from [windows/driver](windows/driver) and signed with a
  certificate that is created for that one build. Windows has to trust it, so the installer adds it
  to the PC's trusted certificates. Its key is destroyed right after signing, so nothing else can
  ever be signed with it;
- a firewall rule that lets devices on your own network connect.

Uninstalling removes the driver, certificate and rule again.

### Mac

Open the DMG and drag **Extendo** into **Applications**. The app isn't notarized, so macOS blocks
the first start: System Settings → Privacy & Security → **Open Anyway**. Then grant **Screen
Recording** when Extendo asks, and allow **local network** access. After an update macOS may want
the Screen Recording permission again: switch Extendo off and on in that list.

## Use

1. **Add display**, pick a size, **Create display**. Arrange it in the system's display settings
   like any monitor.
2. On the other device open the address shown, for example `192.168.1.5:8737`, or scan the QR code.
   With several displays each gets a number: `192.168.1.5:8737/2`.
3. Double-tap or `F` = fullscreen, `S` = statistics.
4. If the device has another shape, **Match this device** resizes the display to fit it, and
   Extendo remembers that.

Quality can be changed live per display. Adaptive mode lowers it when the WiFi struggles and brings
it back afterwards.

## Privacy

Anyone on the same network who opens the address can see that display, so use Extendo on networks
you trust. Other websites and devices outside your network can't get in. Video is encrypted on the
way. Extendo sends nothing to the internet.

## Troubleshooting

**The other device can't connect.** Both must be on the same network; guest WiFi often separates
devices. On Windows with another security suite, allow Extendo in its firewall. If the name ending
in `.local` doesn't work, use the address with numbers.

**Chrome on a Mac says the address is unreachable, but Safari opens it.** macOS blocks Chrome from
the local network. Turn Chrome on in System Settings → Privacy & Security → Local Network, then
restart Chrome.

**"The PC is locked or asking for permission".** Windows doesn't let apps see the lock screen or
administrator prompts. The picture returns by itself.

**No extra monitor on Windows.** Use **Install driver** in the app. Details are in
`C:\ProgramData\Extendo\setup.log`.

**Black picture in a video app.** Protected video (Netflix etc.) can't be captured.

**Laggy on the Surface Go (2.4 GHz WiFi)**
- Disable WiFi power saving (biggest win):
  `sudo iw dev wlan0 set power_save off`; permanently with NetworkManager:
  `/etc/NetworkManager/conf.d/wifi-powersave.conf` → `[connection]` `wifi.powersave = 2`
- Use the *Low Network* preset or Custom with a lower scale; keep Adaptive on.
- Prefer 5 GHz if the router supports it, and put the computer on Ethernet if possible.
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
`chromium --app=http://<ip>:8737 --start-fullscreen` (or `--kiosk`), or in Firefox press F11.

**iPad Safari** – add the page to the Home Screen for a chrome-less fullscreen view; double-tap
toggles fullscreen.

**Something else?** Settings → Logs → Open folder, and [open an issue](../../issues/new/choose).

## Build it yourself

Node 20+ and Rust. Windows also needs the Visual Studio C++ build tools, macOS the Xcode command
line tools.

```sh
npm ci
npx tauri dev                    # run it
npx tauri build                  # installer or app
cd src-tauri && cargo test
```

The Windows driver is built separately with the WDK (`windows/driver/build.ps1`); copy its output
to `src-tauri/driver` and add `--config src-tauri/windows/driver.conf.json` to the build. On Linux
the app runs with a test picture instead of real displays, which is enough to work on the server
and viewer. See [CONTRIBUTING.md](CONTRIBUTING.md).

## Support Extendo

Extendo is free. To help it along, star the repository, [report a problem](../../issues/new/choose)
or send a change.

## License

[MIT](LICENSE). The Windows driver is based on
[SudoVDA](https://github.com/SudoMaker/SudoVDA) (MIT/CC0). Software encoding uses
[OpenH264](https://github.com/cisco/openh264) (BSD-2-Clause), compiled from source.
