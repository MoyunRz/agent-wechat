//! System tray icon with Show/Quit menu and click-to-activate events.
//!
//! Tray events arrive on the platform's tray thread and are forwarded to the
//! GPUI foreground task over a channel. The brand app icon is embedded as
//! RGBA so the tray matches the window icon; menu labels and tooltip follow
//! the current interface language.

use crate::i18n;
use anyhow::Result;
use smol::channel::Sender;
use tray_icon::{
    Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
    menu::{Menu, MenuEvent, MenuItem},
};

const APP_ICON_RGBA: &[u8] = include_bytes!("../assets/app-icon-32.rgba");
const APP_ICON_SIZE: u32 = 32;

#[derive(Debug, Clone, Copy)]
pub enum Command {
    Activate,
    Quit,
}

/// Cloneable tray handle used to retranslate the menu and tooltip after a
/// language switch. The tray icon is reference-counted and lives on the
/// application's main thread.
#[derive(Clone)]
#[cfg_attr(not(feature = "chat-slice"), allow(dead_code))]
pub struct Handle {
    tray: TrayIcon,
    show: MenuItem,
    quit: MenuItem,
}

impl Handle {
    /// Applies the current interface language to the tray menu and tooltip.
    #[cfg_attr(not(feature = "chat-slice"), allow(dead_code))]
    pub fn refresh_labels(&self) {
        self.show.set_text(i18n::t("Show Agent WeChat"));
        self.quit.set_text(i18n::t("Quit"));
        let _ = self.tray.set_tooltip(Some(i18n::t("Agent WeChat")));
    }
}

pub fn install(commands: Sender<Command>) -> Result<Handle> {
    let show = MenuItem::with_id("show", i18n::t("Show Agent WeChat"), true, None);
    let quit = MenuItem::with_id("quit", i18n::t("Quit"), true, None);
    let menu = Menu::with_items(&[&show, &quit])?;
    let icon = Icon::from_rgba(APP_ICON_RGBA.to_vec(), APP_ICON_SIZE, APP_ICON_SIZE)?;
    let tray = TrayIconBuilder::new()
        .with_icon(icon)
        .with_tooltip(i18n::t("Agent WeChat"))
        .with_menu(Box::new(menu))
        .build()?;

    let click_sender = commands.clone();
    TrayIconEvent::set_event_handler(Some(move |event| {
        if let TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        } = event
        {
            let _ = click_sender.send_blocking(Command::Activate);
        }
    }));
    MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |event| {
        let command = match event.id.as_ref() {
            "show" => Some(Command::Activate),
            "quit" => Some(Command::Quit),
            _ => None,
        };
        if let Some(command) = command {
            let _ = commands.send_blocking(command);
        }
    })));
    Ok(Handle { tray, show, quit })
}
