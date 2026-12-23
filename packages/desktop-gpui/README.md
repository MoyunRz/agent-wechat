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

Phase 0 will add and verify: hub API/SSE client, QR login image rendering,
message list and composer, CJK IME and color emoji, system tray, native
notifications, file dialogs, and packaging on Linux/macOS/Windows.
