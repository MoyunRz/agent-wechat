//! Phase 0 chat UI: thread/message lists, Composer, QR login image and SSE status.
//!
//! Text is rendered directly from hub data. Color emoji and CJK IME composition
//! are exercised through `InputState`, which uses GPUI Kit's native text input.

use crate::hub::{HubClient, LoginAttempt, Message, Thread, WechatEvent};
use gpui_kit::{
    component::{
        ActiveTheme as _,
        button::Button,
        h_flex,
        input::{Input, InputEvent, InputState},
        label::Label,
        scroll::ScrollableElement as _,
    },
    prelude::*,
    *,
};
use smol::channel::{self, Receiver};
use std::{path::Path, sync::Arc, time::Duration};
use tempfile::NamedTempFile;

/// Prevent the PoC from sending to a real account unless explicitly enabled.
const SEND_OPT_IN: &str = "GPUI_POC_SEND";

pub struct ChatView {
    hub: Option<Arc<HubClient>>,
    account: Option<String>,
    status: String,
    threads: Vec<Thread>,
    selected_thread: Option<String>,
    messages: Vec<Message>,
    event_count: usize,
    last_event: Option<String>,
    login_attempt: Option<LoginAttempt>,
    qr_file: Option<NamedTempFile>,
    input_state: Entity<InputState>,
    _subscriptions: Vec<Subscription>,
}

impl ChatView {
    pub fn new(
        hub: Option<Arc<HubClient>>,
        initial_status: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input_state = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Type a message (Enter to send; CJK IME and color emoji enabled)")
        });
        let subscriptions = vec![cx.subscribe_in(
            &input_state,
            window,
            move |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter {
                    secondary: false,
                    shift: false,
                } => this.send(window, cx),
                _ => {}
            },
        )];

        let mut this = Self {
            hub,
            account: None,
            status: initial_status,
            threads: Vec::new(),
            selected_thread: None,
            messages: Vec::new(),
            event_count: 0,
            last_event: None,
            login_attempt: None,
            qr_file: None,
            input_state,
            _subscriptions: subscriptions,
        };
        if this.hub.is_some() {
            this.load_accounts(cx);
        }
        this
    }

    fn status(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        self.status = message.into();
        cx.notify();
    }

    fn load_accounts(&mut self, cx: &mut Context<Self>) {
        let Some(hub) = self.hub.clone() else { return };
        self.status("Loading accounts…", cx);
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { hub.list_accounts() })
                .await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(accounts) => {
                    let account = accounts
                        .iter()
                        .find(|item| item.authenticated)
                        .or_else(|| accounts.first())
                        .map(|item| item.id.clone());
                    match account {
                        Some(id) => {
                            this.status(format!("Hub account: {id}"), cx);
                            this.account = Some(id);
                            this.refresh(cx);
                            this.start_events(cx);
                            if std::env::var_os("GPUI_POC_QR").is_some()
                                && std::env::var_os(crate::config::CONFIG_OVERRIDE).is_some()
                            {
                                this.start_login(cx);
                            }
                        }
                        None => this.status("No accounts on this hub", cx),
                    }
                }
                Err(error) => this.status(format!("Hub request failed: {error:#}"), cx),
            });
        })
        .detach();
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let (Some(hub), Some(account)) = (self.hub.clone(), self.account.clone()) else {
            return;
        };
        let thread = self.selected_thread.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let threads = hub.list_threads(&account)?;
                    let messages = match thread.as_deref() {
                        Some(thread) => hub.list_messages(&account, thread)?,
                        None => Vec::new(),
                    };
                    Ok::<_, anyhow::Error>((threads, messages))
                })
                .await;
            let _ = this.update(cx, |this, cx| match result {
                Ok((threads, messages)) => {
                    this.threads = threads;
                    if this.selected_thread.is_none() {
                        this.selected_thread = this.threads.first().map(|item| item.id.clone());
                    }
                    this.messages = messages;
                    cx.notify();
                }
                Err(error) => this.status(format!("Refresh failed: {error:#}"), cx),
            });
        })
        .detach();
    }

    fn select_thread(&mut self, id: String, cx: &mut Context<Self>) {
        if self.selected_thread.as_deref() == Some(id.as_str()) {
            return;
        }
        self.selected_thread = Some(id);
        self.messages.clear();
        cx.notify();
        self.refresh(cx);
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.input_state.read(cx).value().trim().to_owned();
        if text.is_empty() {
            return;
        }
        if std::env::var_os(SEND_OPT_IN).is_none() {
            self.status(
                format!("Send not enabled (set {SEND_OPT_IN}=1 for an isolated test hub)"),
                cx,
            );
            return;
        }
        let (Some(hub), Some(account), Some(thread)) = (
            self.hub.clone(),
            self.account.clone(),
            self.selected_thread.clone(),
        ) else {
            self.status("Select an account and a thread before sending", cx);
            return;
        };
        self.input_state
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.status("Sending…", cx);
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { hub.send_text(&account, &thread, &text) })
                .await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(intent) => {
                    this.status(format!("Send intent {} ({})", intent.id, intent.state), cx);
                    this.refresh(cx);
                }
                Err(error) => this.status(format!("Send failed: {error:#}"), cx),
            });
        })
        .detach();
    }

    fn start_login(&mut self, cx: &mut Context<Self>) {
        let (Some(hub), Some(account)) = (self.hub.clone(), self.account.clone()) else {
            self.status("Select an account before starting QR login", cx);
            return;
        };
        self.status("Starting QR login…", cx);
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let attempt = hub.start_login(&account)?;
                    let mut current = attempt.clone();
                    let mut bytes = None;
                    for _ in 0..10 {
                        let generation = current
                            .result
                            .get("qrGeneration")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0);
                        let ready = current
                            .result
                            .get("qrAvailable")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false)
                            || current.state == "awaiting_scan";
                        if ready {
                            bytes = Some(hub.login_qr(&account, &current.id, generation)?);
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(500));
                        current = hub.get_login_attempt(&account, &attempt.id)?;
                    }
                    Ok::<_, anyhow::Error>((attempt, current, bytes))
                })
                .await;
            let _ = this.update(cx, |this, cx| match result {
                Ok((attempt, current, bytes)) => {
                    this.login_attempt = Some(attempt);
                    match bytes {
                        Some(png) => {
                            this.install_qr(&png, cx);
                            this.status(format!("QR login {} ({})", current.id, current.state), cx);
                        }
                        None => this.status(format!("QR not ready ({})", current.state), cx),
                    }
                }
                Err(error) => this.status(format!("QR login failed: {error:#}"), cx),
            });
        })
        .detach();
    }

    fn install_qr(&mut self, png: &[u8], cx: &mut Context<Self>) {
        use std::io::Write;
        match NamedTempFile::with_suffix(".png").and_then(|mut file| {
            file.write_all(png)?;
            file.flush()?;
            Ok(file)
        }) {
            Ok(file) => {
                self.qr_file = Some(file);
                cx.notify();
            }
            Err(error) => self.status(format!("Cannot store QR image: {error:#}"), cx),
        }
    }

    /// Forwards hub SSE frames from a dedicated OS thread into the foreground.
    fn start_events(&mut self, cx: &mut Context<Self>) {
        let (Some(hub), Some(account)) = (self.hub.clone(), self.account.clone()) else {
            return;
        };
        let (sender, receiver): (_, Receiver<WechatEvent>) = channel::unbounded();
        std::thread::spawn(move || {
            loop {
                if let Err(error) = hub.stream_events(&account, None, |event| {
                    let _ = sender.send_blocking(event);
                }) {
                    let _ = sender.send_blocking(WechatEvent {
                        cursor: String::new(),
                        kind: "stream.error".into(),
                        data: serde_json::json!({ "message": format!("{error:#}") }),
                        created_at: String::new(),
                    });
                }
                std::thread::sleep(Duration::from_secs(2));
            }
        });
        cx.spawn(async move |this, cx| {
            while let Ok(event) = receiver.recv().await {
                let _ = this.update(cx, |this, cx| this.on_event(event, cx));
            }
        })
        .detach();
    }

    fn on_event(&mut self, event: WechatEvent, cx: &mut Context<Self>) {
        self.event_count += 1;
        self.last_event = Some(format!(
            "{} ({}) {}",
            event.kind, event.cursor, event.created_at
        ));
        if event.kind == "stream.error" {
            let detail = event
                .data
                .get("message")
                .and_then(|value| value.as_str())
                .unwrap_or("unknown error");
            self.status(
                format!("Event stream disconnected ({detail}); reconnecting"),
                cx,
            );
        } else if event.kind.contains("message") || event.kind.contains("thread") {
            self.refresh(cx);
        } else {
            cx.notify();
        }
    }
}

impl Render for ChatView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.theme().colors;
        let qr_path = self.qr_file.as_ref().map(|file| file.path().to_path_buf());
        let sample = "IME / emoji: 中文输入 · 😀🎉👍🏽";
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(colors.background)
            .text_color(colors.foreground)
            .child(
                h_flex()
                    .p_3()
                    .gap_2()
                    .border_b_1()
                    .border_color(colors.border)
                    .child(Label::new("Agent WeChat — Phase 0 GPUI PoC"))
                    .child(Label::new(sample))
                    .child(
                        Button::new("refresh")
                            .label("Refresh")
                            .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                    )
                    .child(
                        Button::new("qr")
                            .label("QR login")
                            .on_click(cx.listener(|this, _, _, cx| this.start_login(cx))),
                    )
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
                                drop(cx.prompt_for_new_path(Path::new("/tmp"), Some("export.txt")));
                            }),
                    )
                    .child(
                        Button::new("quit")
                            .label("Quit")
                            .on_click(|_, _, cx| cx.quit()),
                    ),
            )
            .child(
                div()
                    .px_3()
                    .py_1()
                    .text_sm()
                    .text_color(colors.muted_foreground)
                    .child(Label::new(format!(
                        "{} | SSE events: {} | {}",
                        self.status,
                        self.event_count,
                        self.last_event.as_deref().unwrap_or("no events yet")
                    ))),
            )
            .when_some(qr_path, |this, path| {
                this.child(
                    div().px_3().py_2().child(
                        div()
                            .p_2()
                            .bg(rgb(0xffffff))
                            .rounded_md()
                            .border_1()
                            .border_color(rgb(0xd0d0d0))
                            .child(
                                img(path)
                                    .w(px(220.))
                                    .h(px(220.))
                                    .object_fit(ObjectFit::Contain),
                            ),
                    ),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .flex()
                    .border_t_1()
                    .border_color(colors.border)
                    .child(
                        div()
                            .w(px(240.))
                            .flex()
                            .flex_col()
                            .p_2()
                            .gap_1()
                            .overflow_y_scrollbar()
                            .border_r_1()
                            .border_color(colors.border)
                            .children(self.threads.iter().map(|thread| {
                                let id = thread.id.clone();
                                let title = thread
                                    .display_name
                                    .clone()
                                    .unwrap_or_else(|| thread.id.clone());
                                let preview = thread
                                    .last_message
                                    .as_ref()
                                    .map(|item| item.text.clone())
                                    .unwrap_or_default();
                                let selected = self.selected_thread.as_deref() == Some(id.as_str());
                                div()
                                    .id(SharedString::from(format!("thread-{id}")))
                                    .p_2()
                                    .rounded_md()
                                    .when(selected, |this| this.bg(colors.muted))
                                    .child(Label::new(title))
                                    .child(
                                        div()
                                            .id(SharedString::from(format!("thread-preview-{id}")))
                                            .text_xs()
                                            .text_color(colors.muted_foreground)
                                            .child(Label::new(preview)),
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.select_thread(id.clone(), cx)
                                    }))
                            })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .p_3()
                            .gap_2()
                            .overflow_y_scrollbar()
                            .children(self.messages.iter().enumerate().map(|(index, message)| {
                                let key = format!(
                                    "message-{index}-{}",
                                    message.created_at.as_deref().unwrap_or("")
                                );
                                let body = message.body.clone().unwrap_or_default();
                                let from = message.direction.clone().unwrap_or_default();
                                div()
                                    .id(SharedString::from(key.clone()))
                                    .p_2()
                                    .rounded_md()
                                    .bg(colors.muted)
                                    .child(
                                        div()
                                            .id(SharedString::from(format!("{key}-meta")))
                                            .text_xs()
                                            .text_color(colors.muted_foreground)
                                            .child(Label::new(format!(
                                                "{} {}",
                                                from,
                                                message.created_at.as_deref().unwrap_or("")
                                            ))),
                                    )
                                    .child(Label::new(body))
                            })),
                    ),
            )
            .child(
                h_flex()
                    .p_3()
                    .gap_2()
                    .border_t_1()
                    .border_color(colors.border)
                    .child(Input::new(&self.input_state).flex_1())
                    .child(
                        Button::new("send")
                            .label("Send")
                            .on_click(cx.listener(|this, _, window, cx| this.send(window, cx))),
                    ),
            )
    }
}
