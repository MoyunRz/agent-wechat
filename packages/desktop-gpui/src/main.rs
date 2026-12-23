//! Phase 0 GPUI desktop PoC for evaluating a full frontend replacement.
//!
//! This is a standalone experiment, not a shipped application. See README.md.

mod chat_view;
mod config;
mod hub;

use chat_view::ChatView;
use gpui_kit::{prelude::*, *};
use std::sync::Arc;
use tray_icon::{Icon, TrayIconBuilder};

fn connect_hub() -> (Option<Arc<hub::HubClient>>, String) {
    let Some(path) = config::default_path() else {
        return (None, "No desktop config directory".to_owned());
    };
    let config = match config::load(&path) {
        Ok(config) => config,
        Err(error) => return (None, format!("Desktop settings unavailable: {error:#}")),
    };
    let Some(connection) = config::active_connection(&config) else {
        return (None, "No active desktop connection".to_owned());
    };
    let token = if std::env::var_os(config::CONFIG_OVERRIDE).is_some() {
        std::env::var("GPUI_POC_HUB_TOKEN").ok()
    } else {
        None
    };
    let token = match token {
        Some(token) => token,
        None => match config::read_key(&config.installation_id, &connection.id) {
            Ok(Some(token)) => token,
            Ok(None) => return (None, "Hub access key is not in the keyring".to_owned()),
            Err(error) => return (None, format!("Keyring unavailable: {error:#}")),
        },
    };
    match hub::HubClient::new(&connection.endpoint, &token) {
        Ok(client) => (
            Some(Arc::new(client)),
            format!("Hub {} configured", connection.endpoint),
        ),
        Err(error) => (None, format!("Invalid hub connection: {error:#}")),
    }
}

fn main() {
    // A bare virtual X11 display has no status notifier host; enable the tray
    // explicitly when running on a desktop session.
    let _tray = if std::env::var_os("GPUI_POC_TRAY").is_some() {
        let icon =
            Icon::from_rgba(vec![255; 16 * 16 * 4], 16, 16).expect("valid 16x16 RGBA tray icon");
        Some(
            TrayIconBuilder::new()
                .with_icon(icon)
                .with_tooltip("Agent WeChat")
                .build()
                .expect("system tray icon"),
        )
    } else {
        None
    };

    let (hub, status) = connect_hub();

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            let hub = hub.clone();
            let status = status.clone();
            gpui_kit::open_window(WindowOptions::default(), cx, move |window, cx| {
                cx.new(|cx| ChatView::new(hub.clone(), status.clone(), window, cx))
            })
            .detach_and_log_err(cx);
        });
}
