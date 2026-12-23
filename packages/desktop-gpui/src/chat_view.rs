//! Phase 0 chat UI: thread/message lists, Composer, QR login image and SSE status.
//!
//! Text is rendered directly from hub data. Color emoji and CJK IME composition
//! are exercised through `InputState`, which uses GPUI Kit's native text input.

use crate::{
    hub::{HubClient, LoginAttempt, MediaAsset, Message, Thread, WechatEvent},
    video,
    voice::VoicePlayer,
};
use anyhow::Context as _;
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
use std::{path::PathBuf, sync::Arc, time::Duration};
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
    voice_player: VoicePlayer,
    video_frames: Vec<Arc<RenderImage>>,
    video_frame: usize,
    video_label: Option<String>,
    video_animation: bool,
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
            voice_player: VoicePlayer::new(),
            video_frames: Vec::new(),
            video_frame: 0,
            video_label: None,
            video_animation: false,
            input_state,
            _subscriptions: subscriptions,
        };
        if this.hub.is_some() {
            this.load_accounts(cx);
        }
        if let Some(path) = std::env::var_os("GPUI_POC_VIDEO") {
            this.load_video(std::path::PathBuf::from(path), cx);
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
                    let selected = thread.or_else(|| threads.first().map(|item| item.id.clone()));
                    let messages = match selected.as_deref() {
                        Some(thread) => hub.list_messages(&account, thread)?,
                        None => Vec::new(),
                    };
                    Ok::<_, anyhow::Error>((threads, selected, messages))
                })
                .await;
            let _ = this.update(cx, |this, cx| match result {
                Ok((threads, selected, messages)) => {
                    this.threads = threads;
                    this.selected_thread = selected;
                    this.messages = messages;
                    if std::env::var_os("GPUI_POC_VOICE").is_some()
                        && std::env::var_os(crate::config::CONFIG_OVERRIDE).is_some()
                        && let Some(id) = this
                            .messages
                            .iter()
                            .find(|message| message.kind == 34)
                            .map(|message| message.id.clone())
                    {
                        this.play_voice(id, cx);
                    }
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

    fn play_voice(&mut self, message_id: String, cx: &mut Context<Self>) {
        let (Some(hub), Some(account)) = (self.hub.clone(), self.account.clone()) else {
            self.status("Select an account before playing voice", cx);
            return;
        };
        self.status("Loading voice media…", cx);
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let items = hub.lookup_media(&account, std::slice::from_ref(&message_id))?;
                    let item = items
                        .into_iter()
                        .find(|item| item.message_id == message_id)
                        .context("no media lookup result for message")?;
                    let asset = select_voice_asset(&item.assets)
                        .context("no verified voice asset available")?;
                    let url = asset
                        .content_url
                        .as_deref()
                        .context("voice asset has no content URL")?;
                    if asset
                        .content_type
                        .as_deref()
                        .is_some_and(|kind| !kind.starts_with("audio/wav"))
                    {
                        anyhow::bail!("unsupported voice content type");
                    }
                    hub.media_content(url)
                })
                .await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(wav) => match this.voice_player.play(&wav) {
                    Ok(()) => this.status("Playing verified voice WAV", cx),
                    Err(error) => this.status(format!("Audio playback unavailable: {error:#}"), cx),
                },
                Err(error) => this.status(format!("Voice load failed: {error:#}"), cx),
            });
        })
        .detach();
    }

    fn load_video(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let label = path.display().to_string();
        self.status(format!("Decoding video {label}"), cx);
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { video::decode_frames(&path) })
                .await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(frames) => {
                    this.video_label = Some(label);
                    this.video_frames = frames;
                    this.video_frame = 0;
                    this.status(
                        format!("Video spike: {} frames", this.video_frames.len()),
                        cx,
                    );
                    this.animate_video(cx);
                }
                Err(error) => this.status(format!("Video decode failed: {error:#}"), cx),
            });
        })
        .detach();
    }

    fn animate_video(&mut self, cx: &mut Context<Self>) {
        if self.video_animation || self.video_frames.len() < 2 {
            return;
        }
        self.video_animation = true;
        cx.spawn(async move |this, cx| {
            loop {
                smol::Timer::after(Duration::from_millis(1000 / video::FPS as u64)).await;
                let alive = this.update(cx, |this, cx| {
                    if this.video_frames.is_empty() {
                        return false;
                    }
                    this.video_frame = (this.video_frame + 1) % this.video_frames.len();
                    cx.notify();
                    true
                });
                if !alive.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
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

impl ChatView {
    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = cx.theme().colors;
        h_flex()
            .p_3()
            .gap_2()
            .border_b_1()
            .border_color(colors.border)
            .child(Label::new("Agent WeChat — Phase 0 GPUI PoC"))
            .child(Label::new("IME / emoji: 中文输入 · 😀🎉👍🏽"))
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
                Button::new("video")
                    .label("Test video")
                    .on_click(cx.listener(|this, _, _, cx| {
                        match std::env::var_os("GPUI_POC_VIDEO") {
                            Some(path) => this.load_video(PathBuf::from(path), cx),
                            None => this.status("Set GPUI_POC_VIDEO to a local video file", cx),
                        }
                    })),
            )
            .child(
                Button::new("notify")
                    .label("Test notification")
                    .on_click(|_, _, cx| {
                        cx.show_system_notification(SystemNotification {
                            tag: "phase0".into(),
                            title: "Agent WeChat".into(),
                            body: "Phase 0 notification check".into(),
                            actions: vec![
                                SystemNotificationAction {
                                    id: "show".into(),
                                    label: "Show".into(),
                                },
                                SystemNotificationAction {
                                    id: "dismiss".into(),
                                    label: "Dismiss".into(),
                                },
                            ],
                        });
                    }),
            )
            .child(
                Button::new("save")
                    .label("Test file dialog")
                    .on_click(|_, _, cx| {
                        let start = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
                        drop(cx.prompt_for_new_path(&start, Some("export.txt")));
                    }),
            )
            .child(
                Button::new("minimize")
                    .label("Minimize")
                    .on_click(|_, window, _| window.minimize_window()),
            )
            .child(
                Button::new("quit")
                    .label("Quit")
                    .on_click(|_, _, cx| cx.quit()),
            )
    }

    fn render_status(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        div()
            .px_3()
            .py_1()
            .text_sm()
            .text_color(cx.theme().colors.muted_foreground)
            .child(Label::new(format!(
                "{} | SSE events: {} | {}",
                self.status,
                self.event_count,
                self.last_event.as_deref().unwrap_or("no events yet")
            )))
    }

    fn render_qr(&self) -> Option<impl IntoElement + use<>> {
        let path = self.qr_file.as_ref()?.path().to_path_buf();
        Some(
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
    }

    fn render_video(&self) -> Option<impl IntoElement + use<>> {
        let frame = self.video_frames.get(self.video_frame)?.clone();
        let label = format!(
            "{} — frame {}/{}",
            self.video_label.as_deref().unwrap_or("video"),
            self.video_frame + 1,
            self.video_frames.len()
        );
        Some(
            div().px_3().py_2().child(
                div()
                    .p_2()
                    .bg(rgb(0x000000))
                    .rounded_md()
                    .child(
                        img(frame)
                            .w(px(video::WIDTH as f32))
                            .h(px(video::HEIGHT as f32))
                            .object_fit(ObjectFit::Contain),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(0xe0e0e0))
                            .child(Label::new(label)),
                    ),
            ),
        )
    }

    fn render_threads(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = cx.theme().colors;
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
                    .on_click(cx.listener(move |this, _, _, cx| this.select_thread(id.clone(), cx)))
            }))
    }

    fn render_messages(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = cx.theme().colors;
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
                let meta = format!("{} {}", from, message.created_at.as_deref().unwrap_or(""));
                let voice_id = if message.kind == 34 {
                    Some(message.id.clone())
                } else {
                    None
                };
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
                            .child(Label::new(meta)),
                    )
                    .child(Label::new(body))
                    .when_some(voice_id, |this, id| {
                        this.child(
                            h_flex()
                                .gap_2()
                                .child(
                                    Button::new(SharedString::from(format!("{key}-play")))
                                        .label("Play voice")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.play_voice(id.clone(), cx)
                                        })),
                                )
                                .child(
                                    Button::new(SharedString::from(format!("{key}-stop")))
                                        .label("Stop")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.voice_player.stop();
                                            this.status("Voice stopped", cx);
                                        })),
                                ),
                        )
                    })
            }))
    }
}

impl Render for ChatView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.theme().colors;
        let header = self.render_header(cx);
        let status = self.render_status(cx);
        let qr = self.render_qr();
        let video = self.render_video();
        let threads = self.render_threads(cx);
        let messages = self.render_messages(cx);
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(colors.background)
            .text_color(colors.foreground)
            .child(header)
            .child(status)
            .when_some(qr, |this, qr| this.child(qr))
            .when_some(video, |this, video| this.child(video))
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .flex()
                    .border_t_1()
                    .border_color(colors.border)
                    .child(threads)
                    .child(messages),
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

/// Pick the hub-verified WAV copy; pending, expired or external-only assets
/// are not playable.
fn select_voice_asset(assets: &[MediaAsset]) -> Option<&MediaAsset> {
    assets.iter().find(|asset| {
        asset.state == "available"
            && asset
                .content_url
                .as_deref()
                .is_some_and(|url| url.starts_with("/v1/"))
            && (asset.kind.as_deref() == Some("voice")
                || asset
                    .content_type
                    .as_deref()
                    .is_some_and(|kind| kind.starts_with("audio/wav")))
    })
}

#[cfg(test)]
mod tests {
    use crate::{chat_view::select_voice_asset, hub::MediaAsset};

    fn asset(state: &str, kind: &str, url: Option<&str>) -> MediaAsset {
        MediaAsset {
            kind: Some(kind.into()),
            state: state.into(),
            content_type: Some("audio/wav".into()),
            content_url: url.map(str::to_owned),
        }
    }

    #[test]
    fn voice_asset_requires_available_verified_copy() {
        let assets = vec![
            asset("pending", "voice", Some("/v1/accounts/a/media/1/content")),
            asset("available", "voice", Some("https://cdn.example/raw")),
            asset("available", "voice", Some("/v1/accounts/a/media/2/content")),
        ];
        let picked = select_voice_asset(&assets).expect("asset");
        assert_eq!(
            picked.content_url.as_deref(),
            Some("/v1/accounts/a/media/2/content")
        );
    }
}
