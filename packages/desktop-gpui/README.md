# GPUI desktop PoC

A standalone experiment to validate GPUI Kit for replacing the Tauri/React
desktop frontend and to build the shared Rust core for later migration phases.
It is not part of the shipped desktop app, release workflow, or public
interfaces.

## Layout

- `src/`: GPUI Kit desktop shell (chat view, tray, voice playback adapter and
  video frame adapter).
- `crates/wechat-hub-client/`: UI-independent core shared with future frontends:
  hub `/v1` HTTP/SSE client, desktop config and keyring access, chat state,
  background task helpers and media helpers. It has no GPUI or Tauri dependency,
  so its tests run on their own.

## Why it has its own toolchain pin

GPUI Kit 1.1.0's default GPUI backend requires a newer Rust than the main
workspace's 1.93.1 pin (`gpui-macros` uses `str::trim_prefix`). This crate pins
Rust 1.100.1 locally so the PoC does not change the published native crates' MSRV
or the existing CI pins.

## Run

```sh
cargo check --manifest-path packages/desktop-gpui/Cargo.toml
cargo fmt --all --check --manifest-path packages/desktop-gpui/Cargo.toml
cargo clippy --all-targets --locked --manifest-path packages/desktop-gpui/Cargo.toml -- -D warnings
cargo build --manifest-path packages/desktop-gpui/Cargo.toml
cargo +1.100.1 test --workspace --locked --manifest-path packages/desktop-gpui/Cargo.toml
```

On Linux, building needs the development headers for GTK 3, AppIndicator,
fontconfig/freetype, X11, Wayland, xkbcommon, ALSA and Vulkan. Running needs a
desktop session with Wayland or X11. The tray icon is enabled by default; set
`GPUI_POC_NO_TRAY=1` on a bare virtual display with no status notifier host.

## Windows test build

```powershell
cargo +1.100.1 build --release --locked
powershell -ExecutionPolicy Bypass -File packaging/windows-package.ps1
```

On Windows the tray, keyring (`windows-native`), native file dialogs and WASAPI
audio output are used. Install FFmpeg on `PATH` for the video spike. Start a
local hub with a `desktop.json` pointing to it, or let the PoC read the shipped
desktop app's config and keyring. This produces a portable zip for manual
testing; installer signing, notarization and auto-updates from the shipped Tauri
release pipeline are not implemented in this experiment.

Notification action buttons (`Show` / `Dismiss`), tray Show/Quit menu and a
single-instance lock are wired up. GPUI Kit's `SystemNotification` API does not
expose macOS inline text reply, so that Tauri/macOS feature remains a gap.
Closing the main window quits the app; use `Minimize` to hide to the tray.

The window reads the shipped desktop app's settings (`desktop.json`) and access
key from the system keyring, loads accounts/threads/messages from the hub's
`/v1` API, streams `/v1/accounts/{id}/events/stream` via SSE, and shows QR
login images through GPUI's image element. The Composer uses `InputState`, so
CJK IME composition and color emoji can be checked in a desktop session.

Outgoing sends are disabled unless `GPUI_POC_SEND=1` is set, so the PoC cannot
send to a live account by accident.

For a synthetic local hub test, set `AGENT_WECHAT_DESKTOP_CONFIG` to a temporary
`desktop.json` and `GPUI_POC_HUB_TOKEN` to a 32+ character test token; the env
token is only consulted when `AGENT_WECHAT_DESKTOP_CONFIG` is set. With the
normal config path, the keyring is the only credential source. Setting
`GPUI_POC_QR=1` together with the config override starts a QR login attempt on
launch to exercise QR image rendering in a headless check. `GPUI_POC_VOICE=1`
plays the first voice message if a synthetic hub provides a verified WAV copy,
and `GPUI_POC_VIDEO=<path>` decodes and animates a local video through FFmpeg
and GPUI `RenderImage` (bounded to 320x180 at 5 fps, 60 frames).

On a normal hub, voice messages show Play/Stop buttons and fetch only
hub-verified `audio/wav` bytes; the hub already decodes SILK, so the client
does not bundle its own codec or audio cache.

Remaining Phase 0 checks: real desktop audio device and CJK IME / color emoji
rendering, tray and notification activation on Windows/macOS/Linux, and
signed installer/auto-updater parity with the shipped desktop release.
