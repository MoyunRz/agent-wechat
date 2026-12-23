//! Phase 0 GPUI desktop PoC for evaluating a full frontend replacement.
//!
//! This is a standalone experiment, not a shipped application. See README.md.

use gpui_kit::{
    component::{button::Button, label::Label},
    prelude::*,
    *,
};
use tray_icon::{Icon, TrayIconBuilder};

struct HubConnect;

impl Render for HubConnect {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_4()
            .child(Label::new("Agent WeChat"))
            .child(Label::new("Phase 0 GPUI PoC"))
            .child(
                Button::new("notify")
                    .label("Test notification")
                    .on_click(|_, _, cx| {
                        cx.show_system_notification(SystemNotification {
                            tag: "phase0".into(),
                            title: "Agent WeChat".into(),
                            body: "Phase 0 notification check".into(),
                            actions: vec![],
                        });
                    }),
            )
            .child(
                Button::new("save")
                    .label("Test file dialog")
                    .on_click(|_, _, cx| {
                        drop(
                            cx.prompt_for_new_path(
                                std::path::Path::new("/tmp"),
                                Some("export.txt"),
                            ),
                        );
                    }),
            )
            .child(
                Button::new("quit")
                    .label("Quit")
                    .on_click(|_, _, cx| cx.quit()),
            )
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

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(|cx| {
            gpui_kit::init(cx);
            gpui_kit::open_window(WindowOptions::default(), cx, |_, cx| cx.new(|_| HubConnect))
                .detach_and_log_err(cx);
        });
}
