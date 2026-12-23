//! Phase 0 GPUI desktop PoC for evaluating a full frontend replacement.
//!
//! This is a standalone experiment, not a shipped application. See README.md.

#[cfg(feature = "chat-slice")]
mod chat_view;
#[cfg(not(feature = "chat-slice"))]
mod chat_view {
    use gpui_kit::{component::label::Label, prelude::*, *};
    use std::sync::Arc;
    use wechat_hub_client::HubClient;

    pub struct ChatView {
        status: String,
    }

    impl ChatView {
        pub fn new(
            _hub: Option<Arc<HubClient>>,
            initial_status: String,
            _window: &mut Window,
            _cx: &mut Context<Self>,
        ) -> Self {
            Self {
                status: initial_status,
            }
        }
    }

    impl Render for ChatView {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().p_4().child(Label::new(format!(
                "Chat slice disabled (build with --features chat-slice). {}",
                self.status
            )))
        }
    }
}

#[cfg(feature = "chat-slice")]
mod media_ui;
mod tray;
#[cfg(feature = "chat-slice")]
mod video;
#[cfg(feature = "chat-slice")]
mod voice;

use anyhow::{Context, Result};
use chat_view::ChatView;
use gpui_kit::{prelude::*, *};
use std::sync::{Arc, Mutex};
use wechat_hub_client::{HubClient, config};

const LOCK_FILE: &str = "gpui-poc.lock";

fn connect_hub() -> (Option<Arc<HubClient>>, String) {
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
    match HubClient::new(&connection.endpoint, &token) {
        Ok(client) => (
            Some(Arc::new(client)),
            format!("Hub {} configured", connection.endpoint),
        ),
        Err(error) => (None, format!("Invalid hub connection: {error:#}")),
    }
}

/// Cross-platform single-instance guard released by the OS on process exit.
fn single_instance_lock() -> Result<std::fs::File> {
    let base = dirs::data_local_dir()
        .context("no local data directory")?
        .join("io.github.thisnick.agent-wechat");
    std::fs::create_dir_all(&base)?;
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(base.join(LOCK_FILE))?;
    fs2::FileExt::try_lock_exclusive(&file)
        .context("another Agent WeChat GPUI PoC instance is running")?;
    Ok(file)
}

fn main() {
    let _lock = match single_instance_lock() {
        Ok(file) => file,
        Err(error) => {
            eprintln!("{error:#}");
            return;
        }
    };

    let (tray_tx, tray_rx) = smol::channel::unbounded::<tray::Command>();
    // A bare virtual X11 display has no status notifier host; opt out for headless checks.
    let _tray = if std::env::var_os("GPUI_POC_NO_TRAY").is_none() {
        match tray::install(tray_tx) {
            Ok(tray) => Some(tray),
            Err(error) => {
                eprintln!("System tray unavailable: {error:#}");
                None
            }
        }
    } else {
        None
    };

    let (hub, status) = connect_hub();
    let window_slot: Arc<Mutex<Option<AnyWindowHandle>>> = Arc::new(Mutex::new(None));

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);

            let notification_slot = window_slot.clone();
            cx.on_system_notification_response(move |response, cx| {
                if let Some(handle) = *notification_slot.lock().unwrap() {
                    let _ = cx.update_window(handle, |_, window, _| window.activate_window());
                }
                if response.action_id.as_deref() == Some("dismiss") {
                    drop(cx.dismiss_system_notification(&response.tag));
                }
            });

            let tray_slot = window_slot.clone();
            cx.spawn(async move |cx| {
                while let Ok(command) = tray_rx.recv().await {
                    match command {
                        tray::Command::Activate => {
                            if let Some(handle) = *tray_slot.lock().unwrap() {
                                let _ = cx
                                    .update_window(handle, |_, window, _| window.activate_window());
                            }
                        }
                        tray::Command::Quit => cx.update(|app| app.quit()),
                    }
                }
            })
            .detach();

            let options = WindowOptions {
                window_bounds: Some(WindowBounds::centered(None, size(px(1120.), px(800.)), cx)),
                ..Default::default()
            };
            let open = gpui_kit::open_window(options, cx, move |window, cx| {
                cx.new(|cx| ChatView::new(hub.clone(), status.clone(), window, cx))
            });
            let handle_slot = window_slot.clone();
            cx.spawn(async move |_| {
                if let Ok((handle, _)) = open.await {
                    *handle_slot.lock().unwrap() = Some(handle);
                }
            })
            .detach();
        });
}
