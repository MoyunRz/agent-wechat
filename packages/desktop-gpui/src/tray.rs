//! System tray icon with Show/Quit menu and click-to-activate events.
//!
//! Tray events arrive on the platform's tray thread and are forwarded to the
//! GPUI foreground task over a channel.

use anyhow::Result;
use smol::channel::Sender;
use tray_icon::{
    Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
    menu::{Menu, MenuEvent, MenuItem},
};

#[derive(Debug, Clone, Copy)]
pub enum Command {
    Activate,
    Quit,
}

pub fn install(commands: Sender<Command>) -> Result<TrayIcon> {
    let show = MenuItem::with_id("show", "Show Agent WeChat", true, None);
    let quit = MenuItem::with_id("quit", "Quit", true, None);
    let menu = Menu::with_items(&[&show, &quit])?;
    let icon = Icon::from_rgba(vec![255; 16 * 16 * 4], 16, 16)?;
    let tray = TrayIconBuilder::new()
        .with_icon(icon)
        .with_tooltip("Agent WeChat")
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
    Ok(tray)
}
