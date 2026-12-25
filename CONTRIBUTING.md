# Contributing

Bug reports, ideas and pull requests are welcome. For anything big, open an issue first.

## Where things are

| Path | What |
|---|---|
| `src/` | App window (TypeScript, no framework) |
| `viewer/` | The page other devices open, one self-contained file |
| `src-tauri/src/` | Core: config, web server, WebRTC, per-display streamer |
| `src-tauri/src/native/` | One backend per system behind the same functions: `mac.rs`, `windows/`, `stub.rs` (test picture) |
| `src-tauri/native/bridge.m` | macOS capture, encoding and virtual displays |
| `windows/driver/` | Windows virtual display driver |
| `tests/windows-e2e.mjs` | Drives the installed app and a real browser |

## Before a pull request

- `npm run build` and `cargo test` (in `src-tauri`) pass.
- CI builds every platform, installs the app on real Windows machines, creates displays and checks
  the picture that arrives in a browser.
- Errors reach the user in plain words, with what to do about it.
- Viewers are untrusted: escape what they send, and never let them do more than watch.

## Releases

Set the version in `package.json`, `src-tauri/Cargo.toml` and `src-tauri/tauri.conf.json`, then push
a tag such as `v0.2.0`. CI prepares a draft release with all files.
