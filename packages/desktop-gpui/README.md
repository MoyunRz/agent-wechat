# GPUI desktop PoC

A standalone Phase 0 experiment to validate GPUI Kit for replacing the Tauri/React
desktop frontend. It is not part of the shipped desktop app, release workflow, or
public interfaces.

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
```

On Linux, building needs the development headers for GTK 3, AppIndicator,
fontconfig/freetype, X11, Wayland, xkbcommon, ALSA and Vulkan. Running needs a
desktop session with Wayland or X11. Set `GPUI_POC_TRAY=1` to create the tray
icon on a session with a status notifier host (a bare Xvfb display has none).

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
launch to exercise QR image rendering in a headless check.

Phase 0 still needs verification for: voice playback (`wechat-audio`/SILK),
video playback, tray and notification interaction on a real desktop session,
packaging/signing/updater migration, and Linux/macOS/Windows parity.
