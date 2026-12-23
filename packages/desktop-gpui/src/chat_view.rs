//! Phase 2 chat UI: account/auth state, QR login lifecycle, cursor-aware SSE,
//! thread/message lists and the Composer.
//!
//! Text is rendered directly from hub data. Color emoji and CJK IME composition
//! are exercised through `InputState`, which uses GPUI Kit's native text input.

use crate::{video, voice::VoicePlayer};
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
use smol::channel::{self, Receiver, Sender};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tempfile::NamedTempFile;
use wechat_hub_client::{
    AccountSummary, ChatState, EventEffect, HubClient, LoginAttempt, LoginStage, LoginUpdate,
    WechatEvent, config::CONFIG_OVERRIDE, state::stream_error_detail, tasks,
};

/// Prevent the PoC from sending to a real account unless explicitly enabled.
const SEND_OPT_IN: &str = "GPUI_POC_SEND";

enum LoginMsg {
    Started(LoginAttempt),
    Update(LoginUpdate),
    Error(String),
}

enum StreamMsg {
    Connected,
    Event(WechatEvent),
    Error(String),
}

pub struct ChatView {
    hub: Option<Arc<HubClient>>,
    state: ChatState,
    status: String,
    accounts_seq: u64,
    login_attempt: Option<LoginAttempt>,
    login_stage: Option<LoginStage>,
    login_detail: Option<String>,
    login_busy: bool,
    login_seq: u64,
    login_stop: Option<Arc<AtomicBool>>,
    qr_file: Option<NamedTempFile>,
    qr_generation: Option<u64>,
    refresh_seq: u64,
    stream_seq: u64,
    stream_stop: Option<Arc<AtomicBool>>,
    stream_status: String,
    stream_connected_before: bool,
    voice_player: VoicePlayer,
    video_frames: Vec<Arc<RenderImage>>,
    video_frame: usize,
    video_label: Option<String>,
    video_animation: bool,
    input_state: Entity<InputState>,
    trace_enabled: bool,
    _subscriptions: Vec<Subscription>,
}

impl Drop for ChatView {
    fn drop(&mut self) {
        if let Some(stop) = &self.login_stop {
            stop.store(true, Ordering::Relaxed);
        }
        if let Some(stop) = &self.stream_stop {
            stop.store(true, Ordering::Relaxed);
        }
        self.voice_player.stop();
    }
}

impl ChatView {
    pub fn new(
        hub: Option<Arc<HubClient>>,
        initial_status: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        window.set_window_title("Agent WeChat — GPUI Phase 2");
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
            state: ChatState::default(),
            status: initial_status,
            accounts_seq: 0,
            login_attempt: None,
            login_stage: None,
            login_detail: None,
            login_busy: false,
            login_seq: 0,
            login_stop: None,
            qr_file: None,
            qr_generation: None,
            refresh_seq: 0,
            stream_seq: 0,
            stream_stop: None,
            stream_status: "idle".into(),
            stream_connected_before: false,
            voice_player: VoicePlayer::new(),
            video_frames: Vec::new(),
            video_frame: 0,
            video_label: None,
            video_animation: false,
            input_state,
            trace_enabled: std::env::var_os("GPUI_POC_TRACE").is_some(),
            _subscriptions: subscriptions,
        };
        if this.hub.is_some() {
            this.load_accounts(cx);
        }
        if let Some(path) = std::env::var_os("GPUI_POC_VIDEO") {
            this.load_video(PathBuf::from(path), cx);
        }
        this
    }

    fn trace(&self, value: serde_json::Value) {
        if self.trace_enabled {
            eprintln!("[gpui-trace] {value}");
        }
    }

    fn status(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        self.status = message.into();
        cx.notify();
    }

    fn invalidate_refreshes(&mut self) {
        self.refresh_seq = self.refresh_seq.wrapping_add(1);
    }

    fn load_accounts(&mut self, cx: &mut Context<Self>) {
        let Some(hub) = self.hub.clone() else { return };
        self.accounts_seq = self.accounts_seq.wrapping_add(1);
        let seq = self.accounts_seq;
        self.status("Loading accounts…", cx);
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { hub.list_accounts() })
                .await;
            let _ = this.update(cx, |this, cx| {
                if seq != this.accounts_seq {
                    return;
                }
                match result {
                    Ok(accounts) => this.apply_accounts(&accounts, cx),
                    Err(error) => {
                        this.trace(serde_json::json!({
                            "event": "accounts.error",
                            "error": format!("{error:#}"),
                        }));
                        this.status(format!("Hub request failed: {error:#}"), cx);
                    }
                }
            });
        })
        .detach();
    }

    fn apply_accounts(&mut self, accounts: &[AccountSummary], cx: &mut Context<Self>) {
        let previous = self.state.account.clone();
        for account in accounts {
            self.trace(serde_json::json!({
                "event": "account",
                "id": account.id,
                "authenticated": account.authenticated,
                "savedLogin": account.saved_login,
                "alias": account.alias,
                "connection": account.connection,
            }));
        }
        let selected = self.state.set_accounts(accounts);
        match selected {
            Some(id) => {
                if previous.as_deref() != Some(id.as_str()) || !self.state.is_signed_in() {
                    self.state.clear_chat();
                    self.stop_events();
                    self.invalidate_refreshes();
                }
                if self.state.is_signed_in() {
                    self.status(format!("Hub account: {id} (signed in)"), cx);
                    self.trace(serde_json::json!({
                        "event": "account.selected",
                        "id": id,
                        "signedIn": true,
                    }));
                    self.refresh(cx);
                    self.start_events(cx);
                } else {
                    self.stop_events();
                    self.status(format!("Hub account: {id} (signed out)"), cx);
                    self.trace(serde_json::json!({
                        "event": "account.selected",
                        "id": id,
                        "signedIn": false,
                    }));
                    self.maybe_auto_login(cx);
                }
            }
            None => {
                self.state.clear_chat();
                self.stop_events();
                self.stop_login();
                self.invalidate_refreshes();
                self.trace(serde_json::json!({ "event": "accounts.empty" }));
                self.status("No accounts on this hub", cx);
            }
        }
    }

    fn maybe_auto_login(&mut self, cx: &mut Context<Self>) {
        let active = self
            .login_attempt
            .as_ref()
            .is_some_and(|attempt| !attempt.stage().is_terminal());
        if std::env::var_os("GPUI_POC_QR").is_some()
            && std::env::var_os(CONFIG_OVERRIDE).is_some()
            && !self.login_busy
            && !active
        {
            self.start_login(cx);
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if !self.state.is_signed_in() {
            return;
        }
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            return;
        };
        let thread = self.state.selected_thread.clone();
        let trace_account = account.clone();
        self.refresh_seq = self.refresh_seq.wrapping_add(1);
        let seq = self.refresh_seq;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    tasks::fetch_snapshot(&hub, &account, thread.as_deref())
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if seq != this.refresh_seq {
                    return;
                }
                match result {
                    Ok(snapshot) => {
                        this.trace_snapshot(&trace_account, &snapshot);
                        this.state.apply_snapshot(
                            snapshot.threads,
                            snapshot.selected_thread,
                            snapshot.messages,
                        );
                        if std::env::var_os("GPUI_POC_VOICE").is_some()
                            && std::env::var_os(CONFIG_OVERRIDE).is_some()
                            && let Some(id) = this
                                .state
                                .messages
                                .iter()
                                .find(|message| message.kind == 34)
                                .map(|message| message.id.clone())
                        {
                            this.play_voice(id, cx);
                        }
                        cx.notify();
                    }
                    Err(error) => {
                        this.trace(serde_json::json!({
                            "event": "snapshot.error",
                            "error": format!("{error:#}"),
                        }));
                        this.status(format!("Refresh failed: {error:#}"), cx);
                    }
                }
            });
        })
        .detach();
    }

    fn trace_snapshot(&self, account: &str, snapshot: &tasks::ChatSnapshot) {
        if !self.trace_enabled {
            return;
        }
        let threads = snapshot
            .threads
            .iter()
            .map(|thread| {
                serde_json::json!({
                    "id": thread.id,
                    "kind": thread.kind,
                    "displayName": thread.display_name,
                    "peerId": thread.peer_id,
                    "unreadCount": thread.unread_count,
                    "muted": thread.muted,
                    "pinned": thread.pinned,
                    "preview": thread.last_message.as_ref().map(|preview| preview.text.clone()),
                })
            })
            .collect::<Vec<_>>();
        let messages = snapshot
            .messages
            .iter()
            .map(|message| {
                serde_json::json!({
                    "id": message.id,
                    "direction": message.direction,
                    "type": message.kind,
                    "senderId": message.sender_id,
                    "body": message.body,
                    "quote": message.quote.as_ref().and_then(|quote| quote.embedded_text.clone()),
                    "recalled": message.recall.is_some(),
                    "createdAt": message.created_at,
                })
            })
            .collect::<Vec<_>>();
        self.trace(serde_json::json!({
            "event": "snapshot",
            "account": account,
            "selected": snapshot.selected_thread,
            "threads": threads,
            "messages": messages,
        }));
    }

    fn select_thread(&mut self, id: String, cx: &mut Context<Self>) {
        if !self.state.select_thread(id) {
            return;
        }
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
        if !self.state.is_signed_in() {
            self.status("Sign in before sending messages", cx);
            return;
        }
        let (Some(hub), Some(account), Some(thread)) = (
            self.hub.clone(),
            self.state.account.clone(),
            self.state.selected_thread.clone(),
        ) else {
            self.status("Select an account and a thread before sending", cx);
            return;
        };
        self.input_state
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.status("Sending…", cx);
        self.trace(serde_json::json!({
            "event": "send.request",
            "account": account,
            "thread": thread,
            "text": text,
        }));
        let thread_for_bg = thread.clone();
        let text_for_bg = text.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(
                    async move { hub.send_text(&account, &thread_for_bg, &text_for_bg) },
                )
                .await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(intent) => {
                    this.trace(serde_json::json!({
                        "event": "send.result",
                        "thread": thread,
                        "text": text,
                        "intent": intent.id,
                        "state": intent.state,
                        "localMessageId": intent.local_message_id,
                    }));
                    this.status(format!("Send intent {} ({})", intent.id, intent.state), cx);
                    this.refresh(cx);
                }
                Err(error) => {
                    this.trace(serde_json::json!({
                        "event": "send.error",
                        "thread": thread,
                        "text": text,
                        "error": format!("{error:#}"),
                    }));
                    this.status(format!("Send failed: {error:#}"), cx);
                }
            });
        })
        .detach();
    }

    fn stop_login(&mut self) {
        if let Some(stop) = self.login_stop.take() {
            stop.store(true, Ordering::Relaxed);
        }
        self.login_seq = self.login_seq.wrapping_add(1);
        self.login_busy = false;
    }

    fn start_login(&mut self, cx: &mut Context<Self>) {
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            self.status("Select an account before starting QR login", cx);
            return;
        };
        if self.state.is_signed_in() {
            self.status("Account is already signed in", cx);
            return;
        }
        if self.login_busy {
            self.status("QR login is already in progress", cx);
            return;
        }
        self.stop_login();
        self.login_seq = self.login_seq.wrapping_add(1);
        let seq = self.login_seq;
        let stop = Arc::new(AtomicBool::new(false));
        self.login_stop = Some(stop.clone());
        self.login_busy = true;
        self.login_attempt = None;
        self.login_stage = Some(LoginStage::Pending);
        self.login_detail = None;
        self.qr_file = None;
        self.qr_generation = None;
        self.status("Starting QR login…", cx);
        self.trace(serde_json::json!({
            "event": "login.start",
            "account": account,
        }));

        let (sender, receiver): (Sender<LoginMsg>, Receiver<LoginMsg>) = channel::unbounded();
        std::thread::spawn(move || {
            let result = (|| -> anyhow::Result<()> {
                let started = hub.start_login(&account)?;
                if sender
                    .send_blocking(LoginMsg::Started(started.clone()))
                    .is_err()
                {
                    return Ok(());
                }
                tasks::follow_login(
                    &hub,
                    &account,
                    &started.id,
                    Duration::from_millis(900),
                    || stop.load(Ordering::Relaxed) || sender.is_closed(),
                    |update| sender.send_blocking(LoginMsg::Update(update)).is_ok(),
                )
            })();
            if let Err(error) = result {
                let _ = sender.send_blocking(LoginMsg::Error(format!("{error:#}")));
            }
        });

        cx.spawn(async move |this, cx| {
            while let Ok(message) = receiver.recv().await {
                let alive = this.update(cx, |this, cx| {
                    if seq != this.login_seq {
                        return false;
                    }
                    this.on_login_msg(message, cx);
                    true
                });
                if !alive.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
    }

    fn on_login_msg(&mut self, message: LoginMsg, cx: &mut Context<Self>) {
        match message {
            LoginMsg::Started(attempt) => {
                self.trace(serde_json::json!({
                    "event": "login.started",
                    "attempt": attempt.id,
                    "state": attempt.state,
                }));
                self.login_attempt = Some(attempt);
                self.login_busy = true;
            }
            LoginMsg::Update(update) => {
                let stage = update.stage;
                let detail = update.detail.clone();
                self.login_attempt = Some(update.attempt.clone());
                self.login_stage = Some(stage);
                self.login_detail = detail.clone();
                let mut qr_len = 0;
                if let Some(png) = update.qr_png {
                    qr_len = png.len();
                    self.install_qr(&png, Some(update.qr_generation), cx);
                }
                self.trace(serde_json::json!({
                    "event": "login.update",
                    "attempt": update.attempt.id,
                    "state": update.attempt.state,
                    "stage": stage.label(),
                    "terminal": stage.is_terminal(),
                    "succeeded": stage == LoginStage::Succeeded,
                    "generation": update.qr_generation,
                    "qrBytes": qr_len,
                    "detail": detail,
                }));
                if stage.is_terminal() {
                    self.login_busy = false;
                    if let Some(stop) = self.login_stop.take() {
                        stop.store(true, Ordering::Relaxed);
                    }
                    if stage != LoginStage::Succeeded {
                        self.qr_file = None;
                        self.qr_generation = None;
                    }
                    let suffix = detail
                        .map(|value| format!(" — {value}"))
                        .unwrap_or_default();
                    match stage {
                        LoginStage::Succeeded => {
                            self.status(format!("QR login succeeded{suffix}"), cx);
                            self.load_accounts(cx);
                        }
                        _ => self.status(
                            format!("QR login {}{suffix}", stage.label().to_lowercase()),
                            cx,
                        ),
                    }
                } else {
                    let suffix = detail
                        .map(|value| format!(" — {value}"))
                        .unwrap_or_default();
                    self.status(format!("QR login: {}{suffix}", stage.label()), cx);
                }
            }
            LoginMsg::Error(error) => {
                self.login_busy = false;
                self.trace(serde_json::json!({
                    "event": "login.error",
                    "error": error,
                }));
                self.status(format!("QR login failed: {error}"), cx);
            }
        }
    }

    fn cancel_login(&mut self, cx: &mut Context<Self>) {
        let (Some(hub), Some(account), Some(attempt)) = (
            self.hub.clone(),
            self.state.account.clone(),
            self.login_attempt.clone(),
        ) else {
            self.status("No QR login to cancel", cx);
            return;
        };
        if attempt.stage().is_terminal() {
            self.status("QR login has already finished", cx);
            return;
        }
        let seq = self.login_seq;
        self.status("Cancelling QR login…", cx);
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { hub.cancel_login(&account, &attempt.id) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if seq != this.login_seq {
                    return;
                }
                match result {
                    Ok(attempt) => {
                        if let Some(stop) = this.login_stop.take() {
                            stop.store(true, Ordering::Relaxed);
                        }
                        this.login_seq = this.login_seq.wrapping_add(1);
                        this.login_busy = false;
                        let stage = attempt.stage();
                        this.login_stage = Some(stage);
                        this.login_attempt = Some(attempt.clone());
                        this.qr_file = None;
                        this.qr_generation = None;
                        this.login_detail = attempt.detail().map(str::to_owned);
                        this.trace(serde_json::json!({
                            "event": "login.cancelled",
                            "attempt": attempt.id,
                            "state": attempt.state,
                            "stage": stage.label(),
                        }));
                        this.status(format!("QR login {}", stage.label().to_lowercase()), cx);
                    }
                    Err(error) => {
                        this.trace(serde_json::json!({
                            "event": "login.cancel.error",
                            "error": format!("{error:#}"),
                        }));
                        this.status(format!("Cancel failed: {error:#}"), cx);
                    }
                }
            });
        })
        .detach();
    }

    fn install_qr(&mut self, png: &[u8], generation: Option<u64>, cx: &mut Context<Self>) {
        use std::io::Write;
        match NamedTempFile::with_suffix(".png").and_then(|mut file| {
            file.write_all(png)?;
            file.flush()?;
            Ok(file)
        }) {
            Ok(file) => {
                self.qr_file = Some(file);
                self.qr_generation = generation;
                cx.notify();
            }
            Err(error) => self.status(format!("Cannot store QR image: {error:#}"), cx),
        }
    }

    fn play_voice(&mut self, message_id: String, cx: &mut Context<Self>) {
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            self.status("Select an account before playing voice", cx);
            return;
        };
        if !self.state.is_signed_in() {
            self.status("Sign in before playing voice", cx);
            return;
        }
        self.status("Loading voice media…", cx);
        let trace_id = message_id.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(
                    async move { tasks::fetch_voice_wav(&hub, &account, &message_id) },
                )
                .await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(wav) => match this.voice_player.play(&wav) {
                    Ok(()) => {
                        this.trace(serde_json::json!({
                            "event": "voice.played",
                            "messageId": trace_id,
                            "bytes": wav.len(),
                        }));
                        this.status("Playing verified voice WAV", cx);
                    }
                    Err(error) => this.status(format!("Audio playback unavailable: {error:#}"), cx),
                },
                Err(error) => {
                    this.trace(serde_json::json!({
                        "event": "voice.error",
                        "messageId": trace_id,
                        "error": format!("{error:#}"),
                    }));
                    this.status(format!("Voice load failed: {error:#}"), cx);
                }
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

    fn stop_events(&mut self) {
        if let Some(stop) = self.stream_stop.take() {
            stop.store(true, Ordering::Relaxed);
        }
        self.stream_seq = self.stream_seq.wrapping_add(1);
        self.stream_status = "idle".into();
        self.stream_connected_before = false;
    }

    /// Forwards hub SSE frames from a dedicated OS thread into the foreground.
    fn start_events(&mut self, cx: &mut Context<Self>) {
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            return;
        };
        self.stop_events();
        self.stream_status = "connecting".into();
        let seq = self.stream_seq;
        let stop = Arc::new(AtomicBool::new(false));
        self.stream_stop = Some(stop.clone());
        let (sender, receiver): (Sender<StreamMsg>, Receiver<StreamMsg>) = channel::unbounded();
        std::thread::spawn(move || {
            tasks::follow_events(
                &hub,
                &account,
                Duration::from_millis(1600),
                || stop.load(Ordering::Relaxed),
                || {
                    let _ = sender.send_blocking(StreamMsg::Connected);
                },
                |event| {
                    let _ = sender.send_blocking(StreamMsg::Event(event));
                },
                |error| {
                    let _ = sender.send_blocking(StreamMsg::Error(format!("{error:#}")));
                },
            );
        });
        cx.spawn(async move |this, cx| {
            while let Ok(message) = receiver.recv().await {
                let alive = this.update(cx, |this, cx| {
                    if seq != this.stream_seq {
                        return false;
                    }
                    this.on_stream_msg(message, cx);
                    true
                });
                if !alive.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
    }

    fn on_stream_msg(&mut self, message: StreamMsg, cx: &mut Context<Self>) {
        match message {
            StreamMsg::Connected => {
                let reconnected = self.stream_connected_before;
                self.stream_connected_before = true;
                self.stream_status = "live".into();
                let _ = self.state.record_event(&WechatEvent::stream_connected());
                self.trace(serde_json::json!({
                    "event": "stream.connected",
                    "reconnected": reconnected,
                }));
                if reconnected {
                    self.status("Event stream reconnected", cx);
                    self.refresh(cx);
                } else {
                    cx.notify();
                }
            }
            StreamMsg::Error(error) => {
                let event = WechatEvent::stream_error(&anyhow::anyhow!(error));
                let detail = stream_error_detail(&event)
                    .unwrap_or("unknown error")
                    .to_owned();
                let _ = self.state.record_event(&event);
                self.stream_status = "reconnecting".into();
                self.trace(serde_json::json!({
                    "event": "stream.error",
                    "detail": detail,
                }));
                self.status(
                    format!("Event stream disconnected ({detail}); reconnecting"),
                    cx,
                );
            }
            StreamMsg::Event(event) => {
                let effect = self.state.record_event(&event);
                if let Some((id, state)) = event.send_update() {
                    self.trace(serde_json::json!({
                        "event": "send.updated",
                        "id": id,
                        "state": state,
                    }));
                    self.status(format!("Send {id}: {state}"), cx);
                }
                self.trace(serde_json::json!({
                    "event": "stream.event",
                    "cursor": event.cursor,
                    "kind": event.kind,
                    "data": event.data,
                }));
                match effect {
                    EventEffect::Refresh => self.refresh(cx),
                    EventEffect::Redraw => cx.notify(),
                }
            }
        }
    }
}

impl ChatView {
    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = cx.theme().colors;
        let account_text = match &self.state.account {
            Some(account) if self.state.is_signed_in() => format!("{account} · signed in"),
            Some(account) => format!("{account} · signed out"),
            None => "no account".to_owned(),
        };
        let login_active = self
            .login_attempt
            .as_ref()
            .is_some_and(|attempt| !attempt.stage().is_terminal());
        h_flex()
            .p_3()
            .gap_2()
            .border_b_1()
            .border_color(colors.border)
            .child(Label::new("Agent WeChat — GPUI Phase 2"))
            .child(
                div()
                    .text_sm()
                    .text_color(colors.muted_foreground)
                    .child(Label::new(account_text)),
            )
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
            .when(login_active, |this| {
                this.child(
                    Button::new("cancel-qr")
                        .label("Cancel QR")
                        .on_click(cx.listener(|this, _, _, cx| this.cancel_login(cx))),
                )
            })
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
                            body: "GPUI notification check".into(),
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
                "{} | SSE: {} | events: {} | {}",
                self.status,
                self.stream_status,
                self.state.event_count,
                self.state.last_event.as_deref().unwrap_or("no events yet")
            )))
    }

    fn render_login(&self, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let attempt = self.login_attempt.as_ref()?;
        let stage = self.login_stage.unwrap_or_else(|| attempt.stage());
        if stage == LoginStage::Succeeded {
            return None;
        }
        let colors = cx.theme().colors;
        let qr_path = self.qr_file.as_ref().map(|file| file.path().to_path_buf());
        let generation = self.qr_generation;
        let detail = self
            .login_detail
            .clone()
            .or_else(|| attempt.detail().map(str::to_owned));
        let expires = attempt.expires_at().map(|time| time.to_string());
        Some(
            h_flex()
                .px_3()
                .py_2()
                .gap_3()
                .border_b_1()
                .border_color(colors.border)
                .when_some(qr_path, |this, path| {
                    this.child(
                        div()
                            .p_2()
                            .bg(rgb(0xffffff))
                            .rounded_md()
                            .border_1()
                            .border_color(rgb(0xd0d0d0))
                            .child(
                                img(path)
                                    .w(px(180.))
                                    .h(px(180.))
                                    .object_fit(ObjectFit::Contain),
                            ),
                    )
                })
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(Label::new(format!("QR login: {}", stage.label())))
                        .child(div().text_xs().text_color(colors.muted_foreground).child(
                            Label::new(format!("attempt {} · state {}", attempt.id, attempt.state)),
                        ))
                        .when_some(generation, |this, generation| {
                            this.child(
                                div()
                                    .text_xs()
                                    .text_color(colors.muted_foreground)
                                    .child(Label::new(format!("QR generation {generation}"))),
                            )
                        })
                        .when_some(detail, |this, detail| {
                            this.child(div().text_sm().child(Label::new(detail)))
                        })
                        .when_some(expires, |this, expires| {
                            this.child(
                                div()
                                    .text_xs()
                                    .text_color(colors.muted_foreground)
                                    .child(Label::new(format!("Expires at {expires}"))),
                            )
                        }),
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
            .w(px(260.))
            .flex()
            .flex_col()
            .p_2()
            .gap_1()
            .overflow_y_scrollbar()
            .border_r_1()
            .border_color(colors.border)
            .children(self.state.threads.iter().map(|thread| {
                let id = thread.id.clone();
                let title = thread
                    .display_name
                    .clone()
                    .filter(|name| !name.is_empty())
                    .or_else(|| thread.peer_id.clone())
                    .unwrap_or_else(|| thread.id.clone());
                let preview = thread
                    .last_message
                    .as_ref()
                    .map(|item| match item.sender_name.as_deref() {
                        Some(name) if !name.is_empty() => format!("{name}: {}", item.text),
                        _ => item.text.clone(),
                    })
                    .unwrap_or_default();
                let badges = [
                    thread
                        .pinned
                        .filter(|pinned| *pinned)
                        .map(|_| "pinned".to_owned()),
                    thread
                        .muted
                        .filter(|muted| *muted)
                        .map(|_| "muted".to_owned()),
                    thread
                        .unread_count
                        .filter(|count| *count > 0)
                        .map(|count| format!("{count} unread")),
                    (thread.kind == "group").then(|| "group".to_owned()),
                ]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" · ");
                let selected = self.state.selected_thread.as_deref() == Some(id.as_str());
                div()
                    .id(SharedString::from(format!("thread-{id}")))
                    .p_2()
                    .rounded_md()
                    .when(selected, |this| this.bg(colors.muted))
                    .when(!badges.is_empty(), |this| {
                        this.child(
                            h_flex()
                                .justify_between()
                                .gap_2()
                                .child(Label::new(title.clone()))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(colors.muted_foreground)
                                        .child(Label::new(badges.clone())),
                                ),
                        )
                    })
                    .when(badges.is_empty(), |this| this.child(Label::new(title)))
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
        if self.state.messages.is_empty() {
            return div()
                .flex_1()
                .flex()
                .flex_col()
                .p_3()
                .overflow_y_scrollbar()
                .child(
                    div()
                        .text_sm()
                        .text_color(colors.muted_foreground)
                        .child(Label::new(if self.state.is_signed_in() {
                            "No messages in this conversation yet"
                        } else {
                            "Sign in to view conversations"
                        })),
                );
        }
        div()
            .flex_1()
            .flex()
            .flex_col()
            .p_3()
            .gap_2()
            .overflow_y_scrollbar()
            .children(
                self.state
                    .messages
                    .iter()
                    .enumerate()
                    .map(|(index, message)| {
                        let key = format!("message-{}-{index}", message.id);
                        let outgoing = message.direction.as_deref() == Some("outgoing");
                        let body = if let Some(recall) = &message.recall {
                            recall
                                .replacement_text
                                .clone()
                                .or_else(|| message.body.clone())
                                .unwrap_or_else(|| "[Message recalled]".to_owned())
                        } else if message.kind == 34 {
                            message
                                .body
                                .clone()
                                .filter(|text| !text.is_empty())
                                .unwrap_or_else(|| "[Voice message]".to_owned())
                        } else {
                            message
                                .body
                                .clone()
                                .filter(|text| !text.is_empty())
                                .unwrap_or_else(|| format!("[Message type {}]", message.kind))
                        };
                        let speaker = if outgoing {
                            "You".to_owned()
                        } else {
                            message
                                .sender_id
                                .clone()
                                .filter(|sender| !sender.is_empty())
                                .unwrap_or_else(|| "Them".to_owned())
                        };
                        let meta = match message.created_at.as_deref() {
                            Some(time) if !time.is_empty() => format!("{speaker} · {time}"),
                            _ => speaker,
                        };
                        let quote = message.quote.as_ref().and_then(|quote| {
                            let text = quote.embedded_text.as_deref().unwrap_or("").trim();
                            if text.is_empty() && quote.sender_name.is_none() {
                                None
                            } else {
                                Some(format!(
                                    "Replying to {}: {text}",
                                    quote.sender_name.as_deref().unwrap_or("message")
                                ))
                            }
                        });
                        let voice_id = (message.kind == 34).then(|| message.id.clone());
                        div()
                            .id(SharedString::from(key.clone()))
                            .w_full()
                            .flex()
                            .when(outgoing, |this| this.justify_end())
                            .child(
                                div()
                                    .id(SharedString::from(format!("{key}-bubble")))
                                    .max_w(px(560.))
                                    .p_2()
                                    .rounded_md()
                                    .bg(if outgoing {
                                        colors.accent.opacity(0.16)
                                    } else {
                                        colors.muted
                                    })
                                    .border_1()
                                    .border_color(if outgoing {
                                        colors.accent.opacity(0.4)
                                    } else {
                                        colors.border
                                    })
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(
                                        div()
                                            .id(SharedString::from(format!("{key}-meta")))
                                            .text_xs()
                                            .text_color(colors.muted_foreground)
                                            .child(Label::new(meta)),
                                    )
                                    .when_some(quote, |this, quote| {
                                        this.child(
                                            div()
                                                .id(SharedString::from(format!("{key}-quote")))
                                                .pl_2()
                                                .border_l_1()
                                                .border_color(colors.border)
                                                .text_xs()
                                                .text_color(colors.muted_foreground)
                                                .child(Label::new(quote)),
                                        )
                                    })
                                    .child(Label::new(body))
                                    .when_some(voice_id, |this, id| {
                                        this.child(
                                            h_flex()
                                                .gap_2()
                                                .child(
                                                    Button::new(SharedString::from(format!(
                                                        "{key}-play"
                                                    )))
                                                    .label("Play voice")
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.play_voice(id.clone(), cx)
                                                    })),
                                                )
                                                .child(
                                                    Button::new(SharedString::from(format!(
                                                        "{key}-stop"
                                                    )))
                                                    .label("Stop")
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.voice_player.stop();
                                                        this.status("Voice stopped", cx);
                                                    })),
                                                ),
                                        )
                                    }),
                            )
                    }),
            )
    }
}

impl Render for ChatView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.theme().colors;
        let header = self.render_header(cx);
        let status = self.render_status(cx);
        let login = self.render_login(cx);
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
            .when_some(login, |this, login| this.child(login))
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
