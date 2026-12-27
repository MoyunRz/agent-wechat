//! Phase 2 chat UI: account/auth state, QR login lifecycle, cursor-aware SSE,
//! thread/message lists and the Composer.
//!
//! Text is rendered directly from hub data. Color emoji and CJK IME composition
//! are exercised through `InputState`, which uses GPUI Kit's native text input.

mod ai_ui;
mod contacts_ui;
mod groups_ui;
mod moments_ui;
mod requests_ui;
mod search_ui;
mod settings_ui;
mod support_ui;

use crate::i18n::Locale;
use crate::{
    assets, error_text::user_error_detail, i18n, media_ui, theme, trf, ui_settings, video,
    voice::VoicePlayer,
};
use gpui_kit::{
    assets::IconName,
    component::{
        ActiveTheme as _, Disableable as _, Icon, InteractiveElementExt as _, Sizable as _,
        TitleBar,
        button::{Button, ButtonVariants as _},
        h_flex,
        input::{Input, InputEvent, InputState, Textarea, TextareaState},
        menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem},
        popover::Popover,
        resizable::{HandleEdge, resize_handle},
        scroll::ScrollableElement as _,
        slider::{Slider, SliderEvent, SliderState, SliderValue},
        spinner::Spinner,
        switch::Switch,
        v_flex,
    },
    prelude::*,
    *,
};
use serde::{Deserialize, Serialize};
use smol::channel::{self, Receiver, Sender};
use std::{
    collections::{HashMap, HashSet},
    io::Write as _,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tempfile::NamedTempFile;
use wechat_hub_client::{
    AccountSettings, AccountSummary, AiConfig, AiConfigInput, ChatState, EventEffect, HubClient,
    LoginAttempt, LoginStage, LoginUpdate, MediaAsset, ProactiveCacheKinds, PurgedMediaCache,
    SendTextOptions, Thread, WechatEvent,
    client::HubApiError,
    config::CONFIG_OVERRIDE,
    media::{self, MediaProblem, MediaProblemKind, MediaViewKind, OutboundMediaKind},
    support::leads::SUPPORT_LEAD_SUMMARY_MAX_CHARS,
    tasks::{self, MediaFetchOutcome},
};

/// The chat list can be dragged between these bounds. The upper bound is also
/// capped by the room left for the chat pane and any docked side panel.
const THREADS_MIN_WIDTH: f32 = 200.0;
const THREADS_MAX_WIDTH: f32 = 420.0;
const CHAT_PANE_MIN_WIDTH: f32 = 360.0;
const RAIL_WIDTH: f32 = 60.0;
const ACCOUNT_STRIP_WIDTH: f32 = 60.0;
const TITLEBAR_HEIGHT: f32 = 38.0;
/// Rounded-square avatar size shared by the Chats and Contacts list rows.
const LIST_AVATAR_SIZE: f32 = 40.0;

#[derive(Clone, Copy, Debug, PartialEq)]
struct ChatWorkspaceLayout {
    threads_width: f32,
    threads_min_width: f32,
    threads_max_width: f32,
    details_width: f32,
    members_width: f32,
    contact_width: f32,
    side_panel_overlay: bool,
    chat_pane_width: f32,
    compact_header: bool,
}

#[cfg(test)]
fn chat_workspace_layout(
    workspace_width: f32,
    details_open: bool,
    members_open: bool,
) -> ChatWorkspaceLayout {
    chat_workspace_layout_with_threads(workspace_width, details_open, members_open, None)
}

fn chat_workspace_layout_with_threads(
    workspace_width: f32,
    details_open: bool,
    members_open: bool,
    preferred_threads_width: Option<f32>,
) -> ChatWorkspaceLayout {
    chat_workspace_layout_with_panels_and_threads(
        workspace_width,
        details_open,
        members_open,
        false,
        preferred_threads_width,
    )
}

fn chat_workspace_layout_with_panels_and_threads(
    workspace_width: f32,
    details_open: bool,
    members_open: bool,
    contact_open: bool,
    preferred_threads_width: Option<f32>,
) -> ChatWorkspaceLayout {
    let default_threads_width = if workspace_width < 760.0 {
        212.0
    } else if workspace_width < 1040.0 {
        280.0
    } else if workspace_width < 1320.0 {
        308.0
    } else {
        324.0
    };
    let (details_width, members_width) = if workspace_width < 760.0 {
        (212.0, 296.0)
    } else if workspace_width < 1100.0 {
        (232.0, 292.0)
    } else {
        (260.0, 336.0)
    };
    let contact_width = if workspace_width < 760.0 {
        300.0
    } else if workspace_width < 1040.0 {
        360.0
    } else {
        420.0
    };
    let side_panel_overlay = workspace_width < 880.0
        || (contact_open
            && workspace_width < contact_width + THREADS_MIN_WIDTH + CHAT_PANE_MIN_WIDTH);
    let panel_width = if members_open {
        members_width
    } else if contact_open {
        contact_width
    } else if details_open {
        details_width
    } else {
        0.0
    };
    let docked_panel_width = if side_panel_overlay { 0.0 } else { panel_width };
    let threads_min_width = THREADS_MIN_WIDTH;
    let threads_max_width = (workspace_width - docked_panel_width - CHAT_PANE_MIN_WIDTH)
        .clamp(threads_min_width, THREADS_MAX_WIDTH);
    let threads_width = preferred_threads_width
        .filter(|width| width.is_finite())
        .unwrap_or(default_threads_width)
        .clamp(threads_min_width, threads_max_width);
    let chat_pane_width = (workspace_width - threads_width - docked_panel_width).max(0.0);
    ChatWorkspaceLayout {
        threads_width,
        threads_min_width,
        threads_max_width,
        details_width,
        members_width,
        contact_width,
        side_panel_overlay,
        chat_pane_width,
        compact_header: chat_pane_width < 620.0,
    }
}

/// Drag payload for the chat-list splitter. It draws nothing of its own: the
/// divider handle and the resized list are the feedback.
#[derive(Clone)]
struct ThreadsResizeDrag;

impl Render for ThreadsResizeDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

/// Pointer position and list width when a splitter drag began. `changed`
/// records whether the drag moved past the starting width so releasing an
/// unchanged press does not rewrite the saved settings.
#[derive(Clone, Copy)]
struct ThreadsResizeOrigin {
    x: Pixels,
    width: f32,
    changed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RailView {
    Chats,
    Contacts,
    Requests,
    Ai,
    Support,
    Moments,
    Settings,
    Accounts,
}

impl RailView {
    fn as_str(self) -> &'static str {
        match self {
            Self::Chats => "chats",
            Self::Contacts => "contacts",
            Self::Requests => "requests",
            Self::Ai => "ai",
            Self::Support => "support",
            Self::Moments => "moments",
            Self::Settings => "settings",
            Self::Accounts => "accounts",
        }
    }
}

#[cfg(test)]
mod workspace_layout_tests {
    use super::{
        chat_workspace_layout, chat_workspace_layout_with_panels_and_threads,
        chat_workspace_layout_with_threads,
    };

    #[test]
    fn chat_workspace_stays_usable_at_minimum_window_width() {
        let layout = chat_workspace_layout(580.0, false, false);
        assert_eq!(layout.threads_width, 212.0);
        assert_eq!(layout.chat_pane_width, 368.0);
        assert!(layout.compact_header);
        assert!(layout.side_panel_overlay);
    }

    #[test]
    fn chat_workspace_overlays_side_panels_instead_of_squeezing_on_narrow_windows() {
        let narrow = chat_workspace_layout(720.0, false, true);
        assert!(narrow.side_panel_overlay);
        assert_eq!(narrow.chat_pane_width, 508.0);

        let regular = chat_workspace_layout(940.0, false, true);
        assert!(!regular.side_panel_overlay);
        assert_eq!(regular.chat_pane_width, 368.0);
        assert!(regular.chat_pane_width >= 360.0);
    }

    #[test]
    fn chat_workspace_expands_docked_side_panels_when_space_allows() {
        let compact = chat_workspace_layout(1000.0, false, false);
        let wide = chat_workspace_layout(1600.0, false, false);
        assert!(wide.threads_width > compact.threads_width);
        assert_eq!(wide.details_width, 260.0);
        assert_eq!(wide.members_width, 336.0);
    }

    #[test]
    fn contact_profile_panel_is_wide_enough_for_editing_when_docked() {
        let docked =
            chat_workspace_layout_with_panels_and_threads(1080.0, false, false, true, Some(227.0));
        assert_eq!(docked.contact_width, 420.0);
        assert!(!docked.side_panel_overlay);
        assert_eq!(docked.threads_width, 227.0);
        assert_eq!(docked.chat_pane_width, 433.0);

        let overlay =
            chat_workspace_layout_with_panels_and_threads(900.0, false, false, true, Some(227.0));
        assert_eq!(overlay.contact_width, 360.0);
        assert!(overlay.side_panel_overlay);
        assert_eq!(overlay.chat_pane_width, 673.0);
    }

    #[test]
    fn chat_workspace_honors_dragged_threads_width_within_bounds() {
        let resized = chat_workspace_layout_with_threads(1600.0, false, false, Some(380.0));
        assert_eq!(resized.threads_width, 380.0);
        assert_eq!(resized.chat_pane_width, 1220.0);

        let clamped_max = chat_workspace_layout_with_threads(1600.0, false, false, Some(900.0));
        assert_eq!(clamped_max.threads_width, 420.0);

        let clamped_min = chat_workspace_layout_with_threads(1600.0, false, false, Some(40.0));
        assert_eq!(clamped_min.threads_width, 200.0);

        let docked = chat_workspace_layout_with_threads(940.0, false, true, Some(420.0));
        assert_eq!(docked.threads_width, 288.0);
        assert_eq!(docked.chat_pane_width, 360.0);
        assert!(docked.compact_header);

        let narrow = chat_workspace_layout_with_threads(580.0, false, false, Some(420.0));
        assert_eq!(narrow.threads_width, 220.0);
        assert_eq!(narrow.chat_pane_width, 360.0);
        assert!(narrow.compact_header);

        let fallback = chat_workspace_layout_with_threads(1600.0, false, false, Some(f32::NAN));
        assert_eq!(fallback.threads_width, 324.0);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SettingsCategory {
    Account,
    Appearance,
    Bubble,
    Cache,
    Ai,
    Language,
}

#[derive(Clone, Debug)]
struct PurgeConfirm {
    seconds: Option<u64>,
    label: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct AiMessage {
    role: String,
    content: String,
    #[serde(default)]
    pending: bool,
    #[serde(default)]
    failed: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct AiSession {
    id: String,
    title: String,
    created_at: i64,
    updated_at: i64,
    #[serde(default)]
    messages: Vec<AiMessage>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct AiStore {
    #[serde(default)]
    sessions: Vec<AiSession>,
    #[serde(default)]
    archived: Vec<AiSession>,
    #[serde(default)]
    active_id: Option<String>,
}

enum LoginMsg {
    Started(LoginAttempt),
    Update(LoginUpdate),
    Error { display: String, detail: String },
}

enum StreamMsg {
    Connected,
    Event(WechatEvent),
    Error { display: String, detail: String },
}

#[derive(Clone)]
struct StagedAttachment {
    id: String,
    path: PathBuf,
    name: String,
    size: u64,
    kind: OutboundMediaKind,
}

struct VideoPlayback {
    message_id: Option<String>,
    frames: Vec<Arc<RenderImage>>,
    frame: usize,
    label: String,
}

fn format_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        trf!("{} B", bytes)
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

fn initials_of(name: &str) -> String {
    let trimmed = name.trim();
    match trimmed.chars().next() {
        Some(first) => first.to_uppercase().collect(),
        None => "?".to_owned(),
    }
}

fn avatar_radius(size: f32) -> f32 {
    (size * 0.25).clamp(6.0, 16.0)
}

fn thread_avatar_username(thread: &Thread) -> Option<&str> {
    thread
        .peer_id
        .as_deref()
        .or(Some(thread.id.as_str()))
        .map(str::trim)
        .filter(|username| !username.is_empty())
}

fn thread_profile_id(thread: &Thread) -> String {
    thread
        .peer_id
        .as_deref()
        .map(str::trim)
        .filter(|peer| !peer.is_empty())
        .unwrap_or(thread.id.trim())
        .to_owned()
}

fn thread_supports_contact_profile(thread: &Thread) -> bool {
    let contact_id = thread_profile_id(thread);
    thread.kind != "group"
        && !contact_id.is_empty()
        && !contact_id.starts_with("gh_")
        && !contact_id.ends_with("@openim")
}

fn thread_list_preview(preview_text: String, unread: i64) -> String {
    let unread = unread.max(0);
    if unread > 0 && preview_text.is_empty() {
        trf!("[{} unread]", unread)
    } else if unread > 0 {
        trf!("[{} unread] {}", unread, preview_text)
    } else {
        preview_text
    }
}

fn format_list_time(created_at: Option<&str>) -> String {
    let Some(millis) = created_at.and_then(wechat_hub_client::support::store::parse_rfc3339_millis)
    else {
        return String::new();
    };
    format_list_time_at(millis, wechat_hub_client::support::store::now_millis())
}

fn format_list_time_at(millis: i64, now_ms: i64) -> String {
    let (year, month, day, hour, minute) = wechat_hub_client::support::store::local_clock(millis);
    let (now_year, now_month, now_day, _, _) =
        wechat_hub_client::support::store::local_clock(now_ms);
    if (year, month, day) == (now_year, now_month, now_day) {
        return format!("{hour:02}:{minute:02}");
    }
    let (yesterday_year, yesterday_month, yesterday_day, _, _) =
        wechat_hub_client::support::store::local_clock(now_ms.saturating_sub(86_400_000));
    if (year, month, day) == (yesterday_year, yesterday_month, yesterday_day) {
        return trf!("Yesterday {}", format!("{hour:02}:{minute:02}"));
    }
    if year == now_year {
        format!("{month}/{day}")
    } else {
        format!("{year}/{month}/{day}")
    }
}

fn thread_preview_text(thread: &Thread) -> String {
    let Some(preview) = thread.last_message.as_ref() else {
        return String::new();
    };
    let text = preview.text.trim();
    if !text.is_empty() {
        return text.replace(['\n', '\r'], " ");
    }
    match preview.message_type {
        3 => i18n::t("[Image]"),
        34 => i18n::t("[Voice]"),
        43 => i18n::t("[Video]"),
        47 => i18n::t("[Sticker]"),
        49 => i18n::t("[Link]"),
        _ => String::new(),
    }
}

fn thread_kind_text(thread: &Thread) -> String {
    if thread.kind == "group" || thread.id.ends_with("@chatroom") {
        i18n::t("Group chat")
    } else if thread
        .peer_id
        .as_deref()
        .is_some_and(|peer| peer.starts_with("gh_"))
    {
        i18n::t("Official account")
    } else {
        i18n::t("Direct chat")
    }
}

fn connection_label(connection: Option<&str>, authenticated: bool) -> String {
    let normalized = connection
        .unwrap_or("disconnected")
        .trim()
        .to_ascii_lowercase();
    if authenticated && (normalized == "connected" || normalized == "online") {
        i18n::t("Connected")
    } else if normalized == "connecting" || normalized == "reconnecting" {
        i18n::t("Connecting")
    } else if authenticated {
        i18n::t("Offline")
    } else {
        i18n::t("Signed out")
    }
}

fn account_own_username(account: &AccountSummary) -> Option<&str> {
    account
        .own_username
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
}

fn account_display_name(account: &AccountSummary) -> String {
    if let Some(alias) = account
        .alias
        .as_deref()
        .map(str::trim)
        .filter(|alias| !alias.is_empty())
        && account_own_username(account) != Some(alias)
    {
        return alias.to_owned();
    }
    if let Some(nickname) = account
        .own_nickname
        .as_deref()
        .map(str::trim)
        .filter(|nickname| !nickname.is_empty())
    {
        return nickname.to_owned();
    }
    if let Some(alias) = account
        .alias
        .as_deref()
        .map(str::trim)
        .filter(|alias| !alias.is_empty())
    {
        return alias.to_owned();
    }
    if let Some(username) = account_own_username(account) {
        return username.to_owned();
    }
    if account.authenticated {
        i18n::t("WeChat account")
    } else {
        i18n::t("Signed-out account")
    }
}

#[cfg(test)]
mod account_name_tests {
    use super::{AccountSummary, account_display_name};

    fn summary(authenticated: bool) -> AccountSummary {
        AccountSummary {
            id: "account-13558291700070625418".into(),
            authenticated,
            ..Default::default()
        }
    }

    #[test]
    fn signed_out_accounts_show_a_neutral_name_instead_of_the_account_id() {
        let name = account_display_name(&summary(false));
        assert_eq!(name, crate::i18n::t("Signed-out account"));
        assert!(!name.contains("account-13558291700070625418"));
    }

    #[test]
    fn explicit_alias_nickname_and_username_are_used_in_order() {
        let mut account = summary(true);
        assert_eq!(
            account_display_name(&account),
            crate::i18n::t("WeChat account")
        );
        account.own_username = Some("wxid_demo".into());
        assert_eq!(account_display_name(&account), "wxid_demo");
        account.alias = Some("wxid_demo".into());
        account.own_nickname = Some("Alice".into());
        assert_eq!(account_display_name(&account), "Alice");
        account.alias = Some("Work".into());
        assert_eq!(account_display_name(&account), "Work");
    }
}

#[cfg(test)]
mod avatar_style_tests {
    use super::{
        LIST_AVATAR_SIZE, Thread, avatar_radius, thread_avatar_username, thread_profile_id,
        thread_supports_contact_profile,
    };

    #[test]
    fn avatars_are_rounded_squares_at_every_display_size() {
        for size in [30.0, 34.0, 36.0, 40.0, 42.0, 52.0, 68.0] {
            let radius = avatar_radius(size);
            assert!(radius > 0.0);
            assert!(radius < size / 2.0);
        }
        assert_eq!(avatar_radius(40.0), 10.0);
    }

    #[test]
    fn list_rows_use_40px_avatars() {
        assert_eq!(LIST_AVATAR_SIZE, 40.0);
        assert_eq!(avatar_radius(LIST_AVATAR_SIZE), 10.0);
    }

    #[test]
    fn thread_avatar_uses_the_peer_then_falls_back_to_the_thread_id() {
        let direct = Thread {
            id: "thread-id".into(),
            peer_id: Some(" wxid_peer ".into()),
            ..Default::default()
        };
        assert_eq!(thread_avatar_username(&direct), Some("wxid_peer"));

        let fallback = Thread {
            id: " wxid_thread ".into(),
            ..Default::default()
        };
        assert_eq!(thread_avatar_username(&fallback), Some("wxid_thread"));
    }

    #[test]
    fn contact_profiles_follow_the_conversation_peer() {
        let direct = Thread {
            id: "wxid_peer".into(),
            kind: "direct".into(),
            ..Default::default()
        };
        assert!(thread_supports_contact_profile(&direct));
        assert_eq!(thread_profile_id(&direct), "wxid_peer");

        let group = Thread {
            id: "room@chatroom".into(),
            kind: "group".into(),
            ..Default::default()
        };
        assert!(!thread_supports_contact_profile(&group));

        let official = Thread {
            id: "gh_service".into(),
            kind: "direct".into(),
            peer_id: Some("gh_service".into()),
            ..Default::default()
        };
        assert!(!thread_supports_contact_profile(&official));
    }
}

#[cfg(test)]
mod list_row_tests {
    use super::{format_list_time, format_list_time_at, thread_list_preview};
    use crate::trf;
    use wechat_hub_client::support::store::local_clock;

    fn local_noon_ms() -> i64 {
        let mut now_ms: i64 = 1_781_524_800_000;
        while {
            let (_, _, _, hour, minute) = local_clock(now_ms);
            !(hour == 12 && minute == 30)
        } {
            now_ms += 60_000;
        }
        now_ms
    }

    #[test]
    fn list_preview_prefixes_unread_counts_like_wechat() {
        assert_eq!(thread_list_preview("Hello".into(), 0), "Hello");
        assert_eq!(thread_list_preview("Hello".into(), -1), "Hello");
        assert_eq!(
            thread_list_preview("Hello".into(), 12),
            trf!("[{} unread] {}", 12, "Hello")
        );
        assert_eq!(
            thread_list_preview(String::new(), 3),
            trf!("[{} unread]", 3)
        );
    }

    #[test]
    fn list_times_show_clock_today_yesterday_and_older_dates() {
        let now_ms = local_noon_ms();
        let today_ms = now_ms - 2 * 3_600_000;
        let (_, _, _, hour, minute) = local_clock(today_ms);
        assert_eq!(
            format_list_time_at(today_ms, now_ms),
            format!("{hour:02}:{minute:02}")
        );

        let yesterday_ms = now_ms - 26 * 3_600_000;
        let (year, month, day, hour, minute) = local_clock(yesterday_ms);
        let (now_year, now_month, now_day, _, _) = local_clock(now_ms);
        assert_ne!((year, month, day), (now_year, now_month, now_day));
        assert_eq!(
            format_list_time_at(yesterday_ms, now_ms),
            trf!("Yesterday {}", format!("{hour:02}:{minute:02}"))
        );

        let old_ms = now_ms - 400 * 86_400_000;
        let (year, month, day, _, _) = local_clock(old_ms);
        let expected = if year == now_year {
            format!("{month}/{day}")
        } else {
            format!("{year}/{month}/{day}")
        };
        assert_eq!(format_list_time_at(old_ms, now_ms), expected);
        assert_eq!(format_list_time(None), "");
        assert_eq!(format_list_time(Some("not a date")), "");
    }
}

fn account_connection_tone(
    connection: Option<&str>,
    authenticated: bool,
    offline_mode: bool,
    signing_in: bool,
) -> Hsla {
    let normalized = connection
        .unwrap_or("disconnected")
        .trim()
        .to_ascii_lowercase();
    if signing_in || normalized == "connecting" || normalized == "reconnecting" {
        return theme::warning();
    }
    if !authenticated {
        return theme::muted_soft();
    }
    if offline_mode {
        return theme::warning();
    }
    if normalized == "connected" || normalized == "online" {
        theme::success()
    } else {
        theme::muted()
    }
}

fn badge_text(count: i64) -> String {
    if count > 99 {
        "99+".to_owned()
    } else {
        count.max(0).to_string()
    }
}

/// Formats the seconds left before the QR code expires as `MM:SS`.
fn countdown_clock(remaining: u64) -> String {
    format!("{:02}:{:02}", remaining / 60, remaining % 60)
}

fn login_countdown_label(expires_at: u64) -> Option<String> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs();
    Some(trf!(
        "Expires in {}",
        countdown_clock(expires_at.saturating_sub(now))
    ))
}

/// Starts a login attempt, waiting briefly for a just-cancelled attempt to
/// release the account's operation slot.
fn start_login_when_idle(
    hub: &HubClient,
    account: &str,
    stop: &AtomicBool,
) -> anyhow::Result<LoginAttempt> {
    let mut last_error = None;
    for attempt in 0..80 {
        if stop.load(Ordering::Relaxed) {
            anyhow::bail!("login cancelled");
        }
        match hub.start_login(account) {
            Ok(started) => return Ok(started),
            Err(error) => {
                let busy = error
                    .downcast_ref::<HubApiError>()
                    .is_some_and(|api| api.code.as_deref() == Some("operation_in_progress"));
                if !busy {
                    return Err(error);
                }
                last_error = Some(error);
                if attempt + 1 < 80 {
                    std::thread::sleep(Duration::from_millis(250));
                }
            }
        }
    }
    Err(last_error.unwrap_or_else(|| anyhow::anyhow!("operation_in_progress")))
}

/// Compact uppercase language code for buttons, such as `EN` or `ZH-CN`.
fn translation_target_short(code: &str) -> String {
    code.replace('_', "-").to_ascii_uppercase()
}

/// Voice notes display their rounded duration with the same `55"` shape as
/// WeChat. Notes without saved metadata fall back to a neutral label.
fn format_voice_duration(duration_ms: Option<u32>) -> String {
    match duration_ms.filter(|duration| *duration > 0) {
        Some(duration) => {
            let seconds = ((u64::from(duration) + 500) / 1000).max(1);
            format!("{seconds}\"")
        }
        None => i18n::t("Voice"),
    }
}

/// Compact horizontal bar width: longer notes widen gently, matching the
/// 16" / 55" reference bubbles without ever filling the chat pane.
fn voice_bar_width(duration_ms: Option<u32>, compact: bool) -> f32 {
    let max = if compact { 282.0 } else { 328.0 };
    match duration_ms.filter(|duration| *duration > 0) {
        Some(duration) => {
            let seconds = (duration as f32 / 1000.0).clamp(0.0, 60.0);
            (220.0 + seconds * 1.55).clamp(200.0, max)
        }
        None => 214.0_f32.min(max),
    }
}

#[cfg(test)]
mod voice_bubble_tests {
    use super::{format_voice_duration, voice_bar_width};

    #[test]
    fn voice_duration_matches_reference_labels() {
        assert_eq!(format_voice_duration(Some(55_000)), "55\"");
        assert_eq!(format_voice_duration(Some(16_000)), "16\"");
        assert_eq!(format_voice_duration(Some(16_600)), "17\"");
        assert_eq!(format_voice_duration(Some(400)), "1\"");
    }

    #[test]
    fn voice_bar_width_scales_with_duration_and_stays_bounded() {
        assert!((voice_bar_width(Some(55_000), false) - 305.25).abs() < 0.01);
        assert!((voice_bar_width(Some(16_000), false) - 244.8).abs() < 0.01);
        assert!(voice_bar_width(Some(60_000), true) <= 282.0);
        assert_eq!(voice_bar_width(None, false), 214.0);
    }
}

#[cfg(test)]
mod login_countdown_tests {
    use super::countdown_clock;

    #[test]
    fn countdown_clock_formats_minutes_and_seconds() {
        assert_eq!(countdown_clock(900), "15:00");
        assert_eq!(countdown_clock(61), "01:01");
        assert_eq!(countdown_clock(59), "00:59");
        assert_eq!(countdown_clock(0), "00:00");
    }
}

/// Whether WeChat can translate the message: a text message, the reply text
/// of a quote, or the saved transcript of a voice note.
fn message_can_translate(message: &wechat_hub_client::Message) -> bool {
    if message.recall.is_some() {
        return false;
    }
    match message.kind {
        1 => message
            .body
            .as_deref()
            .is_some_and(|text| !text.trim().is_empty()),
        34 => message.transcript.as_ref().is_some_and(|transcript| {
            transcript.status == "done" && !transcript.text.trim().is_empty()
        }),
        49 if message.app_message_type == Some(57) => {
            message
                .body
                .as_deref()
                .is_some_and(|text| !text.trim().is_empty())
                || message
                    .quote
                    .as_ref()
                    .and_then(|quote| quote.embedded_text.as_deref())
                    .is_some_and(|text| !text.trim().is_empty())
        }
        _ => false,
    }
}

/// Collapses line breaks and repeated spacing so a message can be used on one
/// line in the AI prompt input or as a search phrase.
fn collapse_inline_text(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The phrase a "Search" menu action puts into global search. The daemon
/// matches every whitespace-separated term as a substring, so a short leading
/// excerpt finds the message without exceeding the API's 256-character limit.
fn search_query_from_text(text: &str) -> String {
    collapse_inline_text(text).chars().take(32).collect()
}

/// Whether an outgoing message can be recalled through WeChat: it must be our
/// own message, still present, and carry the exact server ID the hub expects.
fn message_can_recall(message: &wechat_hub_client::Message, outgoing: bool) -> bool {
    outgoing
        && message.recall.is_none()
        && message
            .server_id
            .as_deref()
            .is_some_and(|server| !server.trim().is_empty())
}

/// Turns a finished recall operation into either success or readable copy.
fn recall_operation_outcome(operation: &wechat_hub_client::Operation) -> Result<(), String> {
    let status = operation
        .result
        .as_ref()
        .and_then(|result| result.get("status"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    if operation.state == "succeeded" || matches!(status, "recalled" | "already_recalled") {
        return Ok(());
    }
    Err(match status {
        "not_eligible" | "not_self" => i18n::t("This message can no longer be recalled"),
        "unavailable" => i18n::t("This message cannot be recalled"),
        "needs_review" => {
            i18n::t("The recall result is uncertain. Check the chat before trying again.")
        }
        _ if operation.state == "needs_review" => {
            i18n::t("The recall result is uncertain. Check the chat before trying again.")
        }
        _ => i18n::t("Could not recall this message"),
    })
}

/// Adds the actions shared by text and voice message context menus, following
/// WeChat's grouping: edit/read tools first, then reply/AI, then destructive
/// actions. `leading` says whether the caller already added an item above, so
/// separators never appear at the top. Items whose backend capability is
/// missing (forward, favorite, multi-select, remind, delete) are not shown.
fn append_message_menu(
    mut menu: PopupMenu,
    ctx: &MessageMenuContext,
    mut leading: bool,
) -> PopupMenu {
    if let Some(text) = ctx.copy_text.clone() {
        let view = ctx.view.clone();
        leading = true;
        menu = menu.item(
            PopupMenuItem::new(i18n::t("Copy"))
                .icon(IconName::Copy)
                .on_click(move |_, _, cx| {
                    let view = view.clone();
                    let text = text.clone();
                    let _ = view.update(cx, |this, cx| this.copy_message_text(text, cx));
                }),
        );
    }
    if let Some(text) = ctx.text.clone() {
        let view = ctx.view.clone();
        let message = ctx.message.clone();
        leading = true;
        menu = menu.item(
            PopupMenuItem::new(i18n::t("Enlarge"))
                .icon(IconName::Maximize2)
                .on_click(move |_, _, cx| {
                    let view = view.clone();
                    let message = message.clone();
                    let text = text.clone();
                    let _ = view.update(cx, |this, cx| this.enlarge_message(&message, text, cx));
                }),
        );
    }
    if ctx.can_translate_now || ctx.translating {
        let view = ctx.view.clone();
        let id = ctx.message.id.clone();
        leading = true;
        let label = if ctx.translating {
            trf!("Translating to {}…", ctx.target_label)
        } else {
            i18n::t("Translate")
        };
        menu = menu.item(
            PopupMenuItem::new(label)
                .icon(IconName::Languages)
                .disabled(ctx.translating)
                .on_click(move |_, _, cx| {
                    let view = view.clone();
                    let id = id.clone();
                    let _ = view.update(cx, |this, cx| this.translate_message(id, cx));
                }),
        );
    }
    if ctx.has_translation || ctx.clearing_translation {
        let view = ctx.view.clone();
        let id = ctx.message.id.clone();
        leading = true;
        let label = if ctx.clearing_translation {
            i18n::t("Clearing…")
        } else {
            i18n::t("Clear translation")
        };
        menu = menu.item(
            PopupMenuItem::new(label)
                .icon(IconName::X)
                .disabled(ctx.clearing_translation)
                .on_click(move |_, _, cx| {
                    let view = view.clone();
                    let id = id.clone();
                    let _ = view.update(cx, |this, cx| this.clear_message_translation(id, cx));
                }),
        );
    }
    if let Some(text) = ctx.text.clone() {
        let view = ctx.view.clone();
        leading = true;
        menu = menu.item(
            PopupMenuItem::new(i18n::t("Search"))
                .icon(IconName::Search)
                .on_click(move |_, window, cx| {
                    let view = view.clone();
                    let text = text.clone();
                    let _ = view.update(cx, |this, cx| this.search_message_text(text, window, cx));
                }),
        );
    }
    let mut middle = false;
    if (ctx.can_quote || ctx.text.is_some()) && leading {
        menu = menu.separator();
    }
    if ctx.can_quote {
        let view = ctx.view.clone();
        let message = ctx.message.clone();
        middle = true;
        menu = menu.item(
            PopupMenuItem::new(i18n::t("Quote"))
                .icon(IconName::Quote)
                .on_click(move |_, _, cx| {
                    let view = view.clone();
                    let message = message.clone();
                    let _ = view.update(cx, |this, cx| this.start_reply(&message, cx));
                }),
        );
    }
    if let Some(text) = ctx.text.clone() {
        let view = ctx.view.clone();
        middle = true;
        menu = menu.item(
            PopupMenuItem::new(i18n::t("Ask AI"))
                .icon(IconName::Sparkles)
                .on_click(move |_, window, cx| {
                    let view = view.clone();
                    let text = text.clone();
                    let _ = view.update(cx, |this, cx| this.ask_ai_about_text(text, window, cx));
                }),
        );
    }
    if ctx.can_recall || ctx.recalling {
        if leading || middle {
            menu = menu.separator();
        }
        let view = ctx.view.clone();
        let id = ctx.message.id.clone();
        let server_id = ctx.message.server_id.clone().unwrap_or_default();
        let label = if ctx.recalling {
            i18n::t("Recalling…")
        } else {
            i18n::t("Recall")
        };
        menu = menu.item(
            PopupMenuItem::new(label)
                .icon(IconName::Undo2)
                .danger()
                .disabled(ctx.recalling)
                .on_click(move |_, _, cx| {
                    let view = view.clone();
                    let id = id.clone();
                    let server_id = server_id.clone();
                    let _ = view.update(cx, |this, cx| this.recall_message(id, server_id, cx));
                }),
        );
    }
    menu
}

/// Adds the voice-message actions that precede the shared message menu:
/// transcription before a transcript exists, or collapse/expand once it does.
fn append_voice_message_menu(
    mut menu: PopupMenu,
    ctx: &MessageMenuContext,
    transcript_done: bool,
    transcript_collapsed: bool,
    transcribing: bool,
) -> PopupMenu {
    if transcript_done {
        let view = ctx.view.clone();
        let id = ctx.message.id.clone();
        let label = if transcript_collapsed {
            i18n::t("Expand text")
        } else {
            i18n::t("Collapse text")
        };
        menu = menu.item(
            PopupMenuItem::new(label)
                .icon(if transcript_collapsed {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronUp
                })
                .on_click(move |_, _, cx| {
                    let view = view.clone();
                    let id = id.clone();
                    let _ = view.update(cx, |this, cx| {
                        this.toggle_transcript_collapsed(&id, cx);
                    });
                }),
        );
        menu = menu.separator();
    } else {
        let view = ctx.view.clone();
        let id = ctx.message.id.clone();
        let label = if transcribing {
            i18n::t("Transcribing…")
        } else {
            i18n::t("Voice to text")
        };
        menu = menu.item(
            PopupMenuItem::new(label)
                .icon(IconName::AudioLines)
                .disabled(transcribing)
                .on_click(move |_, _, cx| {
                    let view = view.clone();
                    let id = id.clone();
                    let _ = view.update(cx, |this, cx| {
                        this.transcribe_voice_message(id, cx);
                    });
                }),
        );
    }
    append_message_menu(menu, ctx, true)
}

#[cfg(test)]
mod message_menu_tests {
    use super::{
        collapse_inline_text, message_can_recall, recall_operation_outcome, search_query_from_text,
    };
    use crate::i18n;
    use wechat_hub_client::{Message, Operation, RecallInfo};

    #[test]
    fn outgoing_unrecalled_messages_with_server_ids_can_be_recalled() {
        let mut message = Message {
            direction: Some("outgoing".into()),
            server_id: Some("9007199254740993".into()),
            ..Default::default()
        };
        assert!(message_can_recall(&message, true));
        assert!(!message_can_recall(&message, false));

        message.server_id = Some("   ".into());
        assert!(!message_can_recall(&message, true));

        message.server_id = Some("9007199254740993".into());
        message.recall = Some(RecallInfo::default());
        assert!(!message_can_recall(&message, true));
    }

    #[test]
    fn recall_operation_outcomes_map_statuses_to_readable_errors() {
        let mut operation = Operation {
            state: "succeeded".into(),
            result: Some(serde_json::json!({ "status": "recalled" })),
            ..Default::default()
        };
        assert_eq!(recall_operation_outcome(&operation), Ok(()));

        operation.result = Some(serde_json::json!({ "status": "already_recalled" }));
        assert_eq!(recall_operation_outcome(&operation), Ok(()));

        operation.state = "failed".into();
        operation.result = Some(serde_json::json!({ "status": "not_eligible" }));
        assert_eq!(
            recall_operation_outcome(&operation),
            Err(i18n::t("This message can no longer be recalled"))
        );

        operation.result = Some(serde_json::json!({ "status": "unavailable" }));
        assert_eq!(
            recall_operation_outcome(&operation),
            Err(i18n::t("This message cannot be recalled"))
        );

        operation.state = "needs_review".into();
        operation.result = Some(serde_json::json!({ "status": "needs_review" }));
        assert_eq!(
            recall_operation_outcome(&operation),
            Err(i18n::t(
                "The recall result is uncertain. Check the chat before trying again."
            ))
        );
    }

    #[test]
    fn message_search_queries_are_single_line_and_bounded() {
        let text = "  第一行\n第二行   继续   这是一段超过三十二个字符的较长消息内容用于验证截断  ";
        assert_eq!(collapse_inline_text(text).lines().count(), 1);
        let query = search_query_from_text(text);
        assert_eq!(query.chars().count(), 32);
        assert!(query.starts_with("第一行 第二行 继续"));
        assert!(!query.contains('\n'));
    }
}

/// Turns a transcript or translation failure into readable text. Known hub
/// error codes get a specific sentence; anything else keeps `fallback`.
fn message_action_error_text(error: &anyhow::Error, fallback: &str) -> String {
    let code = error
        .downcast_ref::<HubApiError>()
        .and_then(|api| api.code.as_deref());
    match code {
        Some("auth_required" | "profile_keys_missing") => i18n::t("Sign in to this account first"),
        Some("message_not_found" | "not_found") => i18n::t("This message is no longer available"),
        Some("message_recalled") => i18n::t("This message was recalled"),
        Some("voice_message_required") => i18n::t("This is not a voice message"),
        Some("voice_audio_unavailable") => i18n::t("The voice audio is not available"),
        Some("voice_transcription_timeout") => {
            i18n::t("WeChat did not finish transcribing this voice message in time")
        }
        Some("voice_transcription_failed" | "unsupported_voice_trans_audio") => {
            i18n::t("WeChat could not transcribe this voice message")
        }
        Some("voice_transcript_required") => {
            i18n::t("Transcribe this voice message before translating it")
        }
        Some("translation_not_needed") => i18n::t("This message is already in the target language"),
        Some("translation_text_required") => i18n::t("This message has no text to translate"),
        Some("translation_text_too_long") => i18n::t("This message is too long to translate"),
        Some("invalid_translation_language") => i18n::t("This target language is not supported"),
        Some("translation_failed" | "invalid_translated_text" | "repeated_translated_text") => {
            i18n::t("WeChat could not translate this message")
        }
        Some(
            "invalid_recall_request" | "invalid_recall_server_id" | "recall_target_unavailable",
        ) => i18n::t("This message cannot be recalled"),
        Some("recall_target_changed" | "recall_preflight_failed" | "account_identity_mismatch") => {
            i18n::t("This message can no longer be recalled")
        }
        Some("service_stopping" | "session_superseded") => {
            i18n::t("The connection changed. Try again")
        }
        _ => i18n::t(fallback),
    }
}

/// Text node that inherits the surrounding text style (size, color, weight)
/// like the web app's scroll containers; gpui-component's `Label` forces the
/// theme foreground, which breaks muted captions inside coloured rows.
pub(super) struct Label {
    text: SharedString,
}

impl Label {
    pub(super) fn new(text: impl Into<SharedString>) -> Self {
        Self { text: text.into() }
    }
}

impl IntoElement for Label {
    type Element = AnyElement;

    fn into_element(self) -> Self::Element {
        div().child(self.text).into_any_element()
    }
}

pub struct ChatView {
    hub: Option<Arc<HubClient>>,
    state: ChatState,
    status: String,
    thread_list_query: String,
    thread_list_input: Entity<InputState>,
    toast: Option<String>,
    toast_seq: u64,
    account_menu_open: bool,
    accounts: Vec<AccountSummary>,
    add_account_open: bool,
    add_account_alias_input: Entity<InputState>,
    account_creating: bool,
    add_account_error: Option<String>,
    remove_account_target: Option<String>,
    account_removing: bool,
    remove_account_error: Option<String>,
    accounts_seq: u64,
    login_attempt: Option<LoginAttempt>,
    login_stage: Option<LoginStage>,
    login_detail: Option<String>,
    login_busy: bool,
    login_refreshing: bool,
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
    voice_playing: Option<String>,
    media_images: HashMap<String, Arc<RenderImage>>,
    media_fetching: HashSet<String>,
    avatar_images: HashMap<(String, String), Arc<RenderImage>>,
    avatar_fetching: HashSet<(String, String)>,
    avatar_attempted: HashSet<(String, String)>,
    own_profile_fetching: HashSet<(String, String)>,
    own_profile_attempted: HashSet<(String, String)>,
    media_stop: Arc<AtomicBool>,
    media_seq: u64,
    video_playback: Option<VideoPlayback>,
    video_anim_seq: u64,
    auto_voice_played: HashSet<String>,
    collapsed_transcripts: HashSet<String>,
    threads_resize_origin: Option<ThreadsResizeOrigin>,
    translation_menu_open: bool,
    basic_settings_open: bool,
    enlarged_message: Option<EnlargedMessage>,
    message_result_states: HashMap<String, MessageResultState>,
    attachments: Vec<StagedAttachment>,
    attach_seq: u64,
    outbound_stop: Arc<AtomicBool>,
    active_view: RailView,
    pending_initial_view: Option<RailView>,
    settings_category: SettingsCategory,
    ui_settings: ui_settings::UiSettings,
    bubble_font_slider: Entity<SliderState>,
    bubble_in_input: Entity<InputState>,
    bubble_out_input: Entity<InputState>,
    settings_account: Option<AccountSummary>,
    account_refreshing: bool,
    logging_out: bool,
    offline_toggling: bool,
    account_settings: Option<AccountSettings>,
    settings_loading: bool,
    settings_error: Option<String>,
    settings_saving_kind: Option<String>,
    settings_seq: u64,
    cache_purging: bool,
    cache_purge_result: Option<PurgedMediaCache>,
    purge_confirm: Option<PurgeConfirm>,
    ai_config: Option<AiConfig>,
    ai_config_loading: bool,
    ai_config_error: Option<String>,
    ai_form_models: Vec<String>,
    ai_form_reasoning: String,
    ai_saving: bool,
    ai_pulling: bool,
    ai_notice: Option<String>,
    ai_pull_note: Option<String>,
    ai_form_error: Option<String>,
    ai_base_url_input: Entity<InputState>,
    ai_api_key_input: Entity<InputState>,
    ai_model_input: Entity<InputState>,
    ai_new_model_input: Entity<InputState>,
    ai_sessions: Vec<AiSession>,
    ai_archived: Vec<AiSession>,
    ai_active_id: Option<String>,
    ai_session_query: String,
    ai_session_search_input: Entity<InputState>,
    ai_archived_open: bool,
    ai_loaded_account: Option<String>,
    ai_draft: Entity<InputState>,
    ai_streaming: bool,
    ai_stream_stop: Arc<AtomicBool>,
    ai_error: Option<String>,
    ai_seq: u64,
    ai_config_seq: u64,
    ai_inputs_sync_pending: bool,
    ai_model_menu_open: bool,
    draft_threads: Vec<Thread>,
    contacts: contacts_ui::ContactsState,
    requests: requests_ui::RequestsState,
    groups: groups_ui::GroupsState,
    search: search_ui::GlobalSearchState,
    moments: moments_ui::MomentsState,
    support: support_ui::SupportState,
    support_default_prompt_input: Entity<InputState>,
    support_draft_input: Entity<TextareaState>,
    support_prompt_override_input: Entity<InputState>,
    support_rules_text_input: Entity<InputState>,
    support_b3_input: Entity<InputState>,
    support_b4_input: Entity<InputState>,
    support_lead_summary_input: Entity<InputState>,
    support_lead_contact_input: Entity<InputState>,
    support_rules_category_input: Entity<InputState>,
    support_group_search_input: Entity<InputState>,
    support_group_prompt_target: String,
    support_rules_category_sync: bool,
    support_group_search_sync: bool,
    contacts_search_input: Entity<InputState>,
    contact_remark_input: Entity<InputState>,
    contact_request_input: Entity<InputState>,
    requests_search_input: Entity<InputState>,
    thread_search_input: Entity<InputState>,
    global_search_input: Entity<InputState>,
    group_member_search_input: Entity<InputState>,
    mention_search_input: Entity<InputState>,
    input_state: Entity<InputState>,
    tray: Option<crate::tray::Handle>,
    trace_enabled: bool,
    _subscriptions: Vec<Subscription>,
}

/// UI state of one message's transcription and translation requests.
#[derive(Clone, Debug, Default)]
struct MessageResultState {
    transcribing: bool,
    translating: bool,
    clearing_translation: bool,
    recalling: bool,
    transcript_error: Option<String>,
    translation_error: Option<String>,
}

/// A message open in the expanded reading dialog.
#[derive(Clone, Debug)]
struct EnlargedMessage {
    sender: String,
    time: String,
    outgoing: bool,
    text: String,
    translation: Option<String>,
}

/// Per-message values the shared context menu needs. Actions the current
/// message cannot use are left out by [`append_message_menu`].
#[derive(Clone)]
struct MessageMenuContext {
    view: WeakEntity<ChatView>,
    message: wechat_hub_client::Message,
    copy_text: Option<String>,
    text: Option<String>,
    target_label: String,
    can_translate_now: bool,
    translating: bool,
    has_translation: bool,
    clearing_translation: bool,
    can_quote: bool,
    can_recall: bool,
    recalling: bool,
}

/// Language picker shown inside the header popover anchored to its trigger.
fn translation_language_panel(
    target: String,
    view: WeakEntity<ChatView>,
) -> impl IntoElement + use<> {
    v_flex()
        .id("translation-language-menu")
        .occlude()
        .w(px(248.))
        .max_h(px(340.))
        .overflow_y_scrollbar()
        .p(px(6.))
        .gap(px(2.))
        .rounded(px(14.))
        .border_1()
        .border_color(theme::border_strong())
        .bg(theme::panel_elevated())
        .shadow_lg()
        .child(
            div()
                .px(px(8.))
                .pt(px(4.))
                .pb(px(5.))
                .text_size(px(10.5))
                .text_color(theme::muted())
                .child(i18n::t("Translate messages to")),
        )
        .children(
            ui_settings::TRANSLATION_LANGUAGES
                .iter()
                .map(|(code, label)| {
                    let selected = *code == target.as_str();
                    let code_owned = (*code).to_owned();
                    let view = view.clone();
                    h_flex()
                        .id(SharedString::from(format!("translate-to-{code}")))
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .px(px(8.))
                        .py(px(5.))
                        .rounded(px(9.))
                        .cursor_pointer()
                        .text_size(px(12.))
                        .when(selected, |this| {
                            this.bg(theme::accent_soft()).text_color(theme::accent())
                        })
                        .when(!selected, |this| {
                            this.text_color(theme::text_soft()).hover(|style| {
                                style.bg(theme::panel_hover()).text_color(theme::text())
                            })
                        })
                        .child(i18n::t(*label))
                        .when(selected, |this| {
                            this.child(
                                Icon::new(IconName::Check)
                                    .size(px(13.))
                                    .text_color(theme::accent()),
                            )
                        })
                        .on_click(move |_, _, cx| {
                            let _ = view.update(cx, |this, cx| {
                                this.set_translate_target(code_owned.clone(), cx);
                            });
                        })
                }),
        )
}

type BasicSettingsAction = Box<dyn Fn(&mut Window, &mut App) + 'static>;

/// Small login-page panel for switching theme mode and interface language.
fn basic_settings_panel(
    light: bool,
    current_locale: Locale,
    view: WeakEntity<ChatView>,
) -> impl IntoElement + use<> {
    let option = |id: String, label: String, selected: bool, on_select: BasicSettingsAction| {
        h_flex()
            .id(SharedString::from(id))
            .flex_1()
            .h(px(32.))
            .items_center()
            .justify_center()
            .gap(px(5.))
            .rounded(px(9.))
            .border_1()
            .cursor_pointer()
            .text_size(px(12.))
            .when(selected, |this| {
                this.bg(theme::accent_soft())
                    .border_color(theme::accent_alpha(0.32))
                    .text_color(theme::accent())
                    .font_weight(FontWeight::SEMIBOLD)
            })
            .when(!selected, |this| {
                this.bg(theme::panel_soft())
                    .border_color(theme::border())
                    .text_color(theme::text_soft())
                    .hover(|style| style.bg(theme::panel_hover()).text_color(theme::text()))
            })
            .child(label)
            .when(selected, |this| {
                this.child(
                    Icon::new(IconName::Check)
                        .size(px(12.))
                        .text_color(theme::accent()),
                )
            })
            .on_click(move |_, window, cx| on_select(window, cx))
    };

    let theme_view = view.clone();
    let dark = option(
        "basic-settings-theme-dark".to_owned(),
        i18n::t("Dark"),
        !light,
        Box::new(move |_, cx| {
            let _ = theme_view.update(cx, |this, cx| this.set_theme_mode(false, cx));
        }),
    );
    let theme_view = view.clone();
    let light_option = option(
        "basic-settings-theme-light".to_owned(),
        i18n::t("Light"),
        light,
        Box::new(move |_, cx| {
            let _ = theme_view.update(cx, |this, cx| this.set_theme_mode(true, cx));
        }),
    );
    let language_options: Vec<AnyElement> = Locale::ALL
        .into_iter()
        .map(|locale| {
            let locale_view = view.clone();
            option(
                format!("basic-settings-locale-{}", locale.as_str()),
                locale.label().to_owned(),
                current_locale == locale,
                Box::new(move |window, cx| {
                    let _ = locale_view.update(cx, |this, cx| this.set_locale(locale, window, cx));
                }),
            )
            .into_any_element()
        })
        .collect();

    v_flex()
        .id("basic-settings-panel")
        .occlude()
        .w(px(272.))
        .p(px(12.))
        .gap(px(12.))
        .rounded(px(14.))
        .border_1()
        .border_color(theme::border_strong())
        .bg(theme::panel_elevated())
        .shadow_lg()
        .child(
            h_flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .size(px(28.))
                        .rounded(px(9.))
                        .bg(theme::accent_soft())
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            Icon::new(IconName::SlidersHorizontal)
                                .size(px(15.))
                                .text_color(theme::accent()),
                        ),
                )
                .child(
                    div()
                        .text_size(px(13.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(i18n::t("Basic settings")),
                ),
        )
        .child(
            v_flex()
                .gap(px(6.))
                .child(
                    div()
                        .px(px(2.))
                        .text_size(px(11.))
                        .text_color(theme::muted())
                        .child(i18n::t("Theme")),
                )
                .child(h_flex().gap(px(6.)).child(dark).child(light_option)),
        )
        .child(
            v_flex()
                .gap(px(6.))
                .child(
                    div()
                        .px(px(2.))
                        .text_size(px(11.))
                        .text_color(theme::muted())
                        .child(i18n::t("Language")),
                )
                .child(h_flex().gap(px(6.)).children(language_options)),
        )
}

impl Drop for ChatView {
    fn drop(&mut self) {
        if let Some(stop) = &self.login_stop {
            stop.store(true, Ordering::Relaxed);
        }
        if let Some(stop) = &self.stream_stop {
            stop.store(true, Ordering::Relaxed);
        }
        self.media_stop.store(true, Ordering::Relaxed);
        self.outbound_stop.store(true, Ordering::Relaxed);
        self.ai_stream_stop.store(true, Ordering::Relaxed);
        self.support.stop_automation();
        self.video_anim_seq = self.video_anim_seq.wrapping_add(1);
        self.voice_player.stop();
    }
}

impl ChatView {
    pub fn new(
        hub: Option<Arc<HubClient>>,
        initial_status: String,
        tray: Option<crate::tray::Handle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        window.set_window_title("Agent WeChat");
        let input_state =
            cx.new(|cx| InputState::new(window, cx).placeholder(i18n::t("Type a message…")));
        let thread_list_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(i18n::t("Search chats")));
        let ai_base_url_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("https://api.openai.com/v1"));
        let ai_api_key_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(i18n::t("API key (leave blank to keep the stored key)"))
                .masked(true)
        });
        let ai_model_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(i18n::t("Current model id")));
        let ai_new_model_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(i18n::t("Add model id, e.g. gpt-4o-mini"))
        });
        let ai_draft = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(i18n::t("Ask the configured AI model (Enter to send)"))
        });
        let ai_session_search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(i18n::t("Search chats")));
        let contacts_search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(i18n::t("Search contacts or enter a WeChat ID"))
        });
        let contact_remark_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(i18n::t("Add a remark")));
        let contact_request_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(i18n::t("Say hello (optional)")));
        let requests_search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(i18n::t("Search friend requests")));
        let thread_search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(i18n::t("Search in this conversation"))
        });
        let global_search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(i18n::t("Search contacts, groups or messages"))
        });
        let group_member_search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(i18n::t("Search group members")));
        let mention_search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(i18n::t("Search members to mention"))
        });
        let support_default_prompt_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(i18n::t("Leave empty to use the built-in prompt"))
        });
        let support_draft_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder(i18n::t("Generate a draft or type a reply"))
                .auto_grow(3, 8)
        });
        let support_prompt_override_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(i18n::t("Leave empty to use the account default"))
        });
        let support_rules_text_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(i18n::t("Write the full message that will be sent"))
        });
        let support_b3_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(i18n::t("Comma separated; empty accepts all"))
        });
        let support_b4_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(i18n::t("Comma separated blocklist keywords"))
        });
        let support_lead_summary_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(i18n::t("Lead summary (max 80 characters)"))
        });
        let support_lead_contact_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(i18n::t("Masked contact")));
        let support_rules_category_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(i18n::t("Custom category")));
        let support_group_search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(i18n::t("Search support groups")));
        let ui_settings = ui_settings::load();
        let bubble_in_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(i18n::t("Custom hex (#rrggbb)")));
        let bubble_out_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(i18n::t("Custom hex (#rrggbb)")));
        let add_account_alias_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(i18n::t("e.g. work-account")));
        bubble_in_input.update(cx, |state, cx| {
            state.set_value(ui_settings.bubble_in_color.clone(), window, cx);
        });
        bubble_out_input.update(cx, |state, cx| {
            state.set_value(ui_settings.bubble_out_color.clone(), window, cx);
        });
        let bubble_font_slider = cx.new(|_| {
            SliderState::new()
                .min(ui_settings::MIN_BUBBLE_FONT_SIZE)
                .max(ui_settings::MAX_BUBBLE_FONT_SIZE)
                .step(0.5)
                .default_value(ui_settings.bubble_font_size)
        });
        let mut subscriptions = Vec::new();
        subscriptions.push(cx.subscribe_in(
            &input_state,
            window,
            move |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    this.maybe_open_mention_picker(cx);
                    cx.notify();
                }
                InputEvent::PressEnter {
                    secondary: false,
                    shift: false,
                } => this.send(window, cx),
                _ => {}
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &thread_list_input,
            window,
            move |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.thread_list_query = this.thread_list_input.read(cx).value().to_string();
                    cx.notify();
                }
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &contacts_search_input,
            window,
            move |this, _, event: &InputEvent, _, cx| match event {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter {
                    secondary: false,
                    shift: false,
                } => this.start_chat_with_query(cx),
                _ => {}
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &contact_remark_input,
            window,
            move |this, _, event: &InputEvent, _, cx| match event {
                InputEvent::Change => this.contact_remark_changed(cx),
                InputEvent::PressEnter {
                    secondary: false,
                    shift: false,
                } => this.save_contact_remark_now(cx),
                _ => {}
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &contact_request_input,
            window,
            move |_this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &requests_search_input,
            window,
            move |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.requests_search_changed(cx);
                    cx.notify();
                }
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &thread_search_input,
            window,
            move |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.thread_search_changed(cx);
                    cx.notify();
                }
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &global_search_input,
            window,
            move |this, _, event: &InputEvent, _, cx| match event {
                InputEvent::Change => {
                    this.global_search_changed(cx);
                    cx.notify();
                }
                InputEvent::PressEnter {
                    secondary: false,
                    shift: false,
                } => this.activate_global_search_first(cx),
                _ => {}
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &group_member_search_input,
            window,
            move |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.member_search_changed(cx);
                    cx.notify();
                }
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &mention_search_input,
            window,
            move |this, _, event: &InputEvent, _, cx| match event {
                InputEvent::Change => {
                    this.mention_search_changed(cx);
                    cx.notify();
                }
                InputEvent::PressEnter {
                    secondary: false,
                    shift: false,
                } => this.search_mentions(cx),
                _ => {}
            },
        ));
        for input in [
            &ai_base_url_input,
            &ai_api_key_input,
            &ai_model_input,
            &ai_new_model_input,
        ] {
            subscriptions.push(cx.subscribe_in(
                input,
                window,
                move |_this, _, event: &InputEvent, _, cx| {
                    if matches!(event, InputEvent::Change) {
                        cx.notify();
                    }
                },
            ));
        }
        subscriptions.push(cx.subscribe_in(
            &ai_draft,
            window,
            move |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter {
                    secondary: false,
                    shift: false,
                } => this.send_ai_chat(window, cx),
                _ => {}
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &ai_session_search_input,
            window,
            move |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    let value = this.ai_session_search_input.read(cx).value().to_string();
                    if this.ai_session_query.trim().is_empty()
                        && !value.trim().is_empty()
                        && !this.ai_archived.is_empty()
                    {
                        this.ai_archived_open = true;
                    }
                    this.ai_session_query = value;
                    cx.notify();
                }
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &support_default_prompt_input,
            window,
            move |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    let value = this
                        .support_default_prompt_input
                        .read(cx)
                        .value()
                        .to_string();
                    this.support_change_default_prompt(value, cx);
                }
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &support_draft_input,
            window,
            move |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    let value = this.support_draft_input.read(cx).value().to_string();
                    this.support_change_draft(value, cx);
                }
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &support_prompt_override_input,
            window,
            move |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    let value = this
                        .support_prompt_override_input
                        .read(cx)
                        .value()
                        .to_string();
                    this.support_change_prompt_override(value, cx);
                }
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &support_rules_text_input,
            window,
            move |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    let value = this.support_rules_text_input.read(cx).value().to_string();
                    this.support_apply_rules_text(value);
                    cx.notify();
                }
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &support_b3_input,
            window,
            move |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    let value = this.support_b3_input.read(cx).value().to_string();
                    this.support_patch_rules(|rules| rules.b3 = value);
                    cx.notify();
                }
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &support_b4_input,
            window,
            move |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    let value = this.support_b4_input.read(cx).value().to_string();
                    this.support_patch_rules(|rules| rules.b4 = value);
                    cx.notify();
                }
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &support_lead_summary_input,
            window,
            move |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    let value: String = this
                        .support_lead_summary_input
                        .read(cx)
                        .value()
                        .chars()
                        .take(SUPPORT_LEAD_SUMMARY_MAX_CHARS)
                        .collect();
                    if let Some(lead) = this.support.draft_lead.as_mut() {
                        lead.summary = value;
                    }
                    cx.notify();
                }
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &support_lead_contact_input,
            window,
            move |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    let value = this.support_lead_contact_input.read(cx).value().to_string();
                    if let Some(lead) = this.support.draft_lead.as_mut() {
                        lead.contact = value;
                    }
                    cx.notify();
                }
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &support_rules_category_input,
            window,
            move |this, _, event: &InputEvent, _, cx| {
                if matches!(
                    event,
                    InputEvent::PressEnter {
                        secondary: false,
                        shift: false
                    }
                ) {
                    let value = this
                        .support_rules_category_input
                        .read(cx)
                        .value()
                        .trim()
                        .to_owned();
                    this.support_add_custom_category(value, cx);
                }
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &support_group_search_input,
            window,
            move |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.support_group_search_changed(cx);
                }
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &bubble_font_slider,
            window,
            |this, _, event: &SliderEvent, _, cx| {
                let value = match event {
                    SliderEvent::Change(value) | SliderEvent::Release(value) => *value,
                };
                if let SliderValue::Single(value) = value {
                    this.set_bubble_font_size(value, cx);
                }
            },
        ));
        for (input, outgoing) in [(&bubble_in_input, false), (&bubble_out_input, true)] {
            subscriptions.push(cx.subscribe_in(
                input,
                window,
                move |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => this.bubble_color_edited(outgoing, cx),
                    InputEvent::PressEnter { .. } | InputEvent::Blur => {
                        this.bubble_color_committed(outgoing, window, cx);
                    }
                    _ => {}
                },
            ));
        }
        subscriptions.push(cx.subscribe_in(
            &add_account_alias_input,
            window,
            move |this, _, event: &InputEvent, _, cx| match event {
                InputEvent::PressEnter {
                    secondary: false,
                    shift: false,
                } => this.submit_add_account(cx),
                InputEvent::Change => {
                    if this.add_account_error.is_some() {
                        this.add_account_error = None;
                    }
                    cx.notify();
                }
                _ => {}
            },
        ));

        let mut this = Self {
            hub,
            state: ChatState::default(),
            status: initial_status,
            thread_list_query: String::new(),
            thread_list_input,
            toast: None,
            toast_seq: 0,
            account_menu_open: false,
            accounts: Vec::new(),
            add_account_open: false,
            add_account_alias_input,
            account_creating: false,
            add_account_error: None,
            remove_account_target: None,
            account_removing: false,
            remove_account_error: None,
            accounts_seq: 0,
            login_attempt: None,
            login_stage: None,
            login_detail: None,
            login_busy: false,
            login_refreshing: false,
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
            voice_playing: None,
            media_images: HashMap::new(),
            media_fetching: HashSet::new(),
            avatar_images: HashMap::new(),
            avatar_fetching: HashSet::new(),
            avatar_attempted: HashSet::new(),
            own_profile_fetching: HashSet::new(),
            own_profile_attempted: HashSet::new(),
            media_stop: Arc::new(AtomicBool::new(false)),
            media_seq: 0,
            video_playback: None,
            video_anim_seq: 0,
            auto_voice_played: HashSet::new(),
            collapsed_transcripts: HashSet::new(),
            threads_resize_origin: None,
            translation_menu_open: false,
            basic_settings_open: false,
            enlarged_message: None,
            message_result_states: HashMap::new(),
            attachments: Vec::new(),
            attach_seq: 0,
            outbound_stop: Arc::new(AtomicBool::new(false)),
            active_view: RailView::Chats,
            pending_initial_view: None,
            settings_category: SettingsCategory::Account,
            ui_settings,
            bubble_font_slider,
            bubble_in_input,
            bubble_out_input,
            settings_account: None,
            account_refreshing: false,
            logging_out: false,
            offline_toggling: false,
            account_settings: None,
            settings_loading: false,
            settings_error: None,
            settings_saving_kind: None,
            settings_seq: 0,
            cache_purging: false,
            cache_purge_result: None,
            purge_confirm: None,
            ai_config: None,
            ai_config_loading: false,
            ai_config_error: None,
            ai_form_models: Vec::new(),
            ai_form_reasoning: String::new(),
            ai_saving: false,
            ai_pulling: false,
            ai_notice: None,
            ai_pull_note: None,
            ai_form_error: None,
            ai_base_url_input,
            ai_api_key_input,
            ai_model_input,
            ai_new_model_input,
            ai_sessions: Vec::new(),
            ai_archived: Vec::new(),
            ai_active_id: None,
            ai_session_query: String::new(),
            ai_session_search_input,
            ai_archived_open: false,
            ai_loaded_account: None,
            ai_draft,
            ai_streaming: false,
            ai_stream_stop: Arc::new(AtomicBool::new(false)),
            ai_error: None,
            ai_seq: 0,
            ai_config_seq: 0,
            ai_inputs_sync_pending: false,
            ai_model_menu_open: false,
            draft_threads: Vec::new(),
            contacts: contacts_ui::ContactsState::default(),
            requests: requests_ui::RequestsState::default(),
            groups: groups_ui::GroupsState::default(),
            search: search_ui::GlobalSearchState::default(),
            moments: moments_ui::MomentsState::default(),
            support: support_ui::SupportState::new(),
            support_default_prompt_input,
            support_draft_input,
            support_prompt_override_input,
            support_rules_text_input,
            support_b3_input,
            support_b4_input,
            support_lead_summary_input,
            support_lead_contact_input,
            support_rules_category_input,
            support_group_search_input,
            support_group_prompt_target: String::new(),
            support_rules_category_sync: false,
            support_group_search_sync: false,
            contacts_search_input,
            contact_remark_input,
            contact_request_input,
            requests_search_input,
            thread_search_input,
            global_search_input,
            group_member_search_input,
            mention_search_input,
            input_state,
            tray,
            trace_enabled: std::env::var_os("GPUI_POC_TRACE").is_some(),
            _subscriptions: subscriptions,
        };
        if this.hub.is_some() {
            this.load_accounts(cx);
        }
        if let Some(view) =
            std::env::var("GPUI_POC_VIEW")
                .ok()
                .and_then(|value| match value.as_str() {
                    "contacts" => Some(RailView::Contacts),
                    "requests" => Some(RailView::Requests),
                    "ai" => Some(RailView::Ai),
                    "support" => Some(RailView::Support),
                    "moments" => Some(RailView::Moments),
                    "settings" => Some(RailView::Settings),
                    _ => None,
                })
        {
            this.active_view = view;
            this.pending_initial_view = Some(view);
        }
        if let Some(path) = std::env::var_os("GPUI_POC_VIDEO") {
            this.load_video(PathBuf::from(path), cx);
        }
        this
    }

    fn set_active_view(&mut self, view: RailView, cx: &mut Context<Self>) {
        if self.active_view == RailView::Chats && view != RailView::Chats {
            self.reset_contact_detail();
            self.groups.details_open = false;
            self.groups.members_open = false;
        }
        self.active_view = view;
        self.ai_model_menu_open = false;
        match view {
            RailView::Contacts => self.contacts_view_activated(cx),
            RailView::Requests => self.requests_view_activated(cx),
            RailView::Settings => match self.settings_category {
                SettingsCategory::Ai => self.ensure_ai_config(false, cx),
                SettingsCategory::Cache => {
                    self.load_settings_account(cx);
                    self.load_account_settings(false, cx);
                }
                SettingsCategory::Account
                | SettingsCategory::Appearance
                | SettingsCategory::Bubble
                | SettingsCategory::Language => {
                    self.load_settings_account(cx);
                }
            },
            RailView::Ai => self.ensure_ai_config(false, cx),
            RailView::Support => self.support_view_activated(cx),
            RailView::Moments => self.moments_view_activated(cx),
            _ => {}
        }
        self.trace(serde_json::json!({
            "event": "view.select",
            "view": view.as_str(),
        }));
        cx.notify();
    }

    /// Switches the interface language, refreshes input placeholders, AI
    /// session default titles and the tray menu, and redraws all windows.
    pub(super) fn set_locale(
        &mut self,
        locale: Locale,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if i18n::locale() == locale {
            return;
        }
        i18n::set_locale(locale);
        self.refresh_locale_texts(window, cx);
        self.status(i18n::t("Language updated"), cx);
        cx.refresh_windows();
    }

    fn refresh_locale_texts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.set_window_title(&i18n::t("Agent WeChat"));
        let placeholders: [(&Entity<InputState>, &str); 27] = [
            (&self.input_state, "Type a message…"),
            (&self.thread_list_input, "Search chats"),
            (&self.ai_session_search_input, "Search chats"),
            (
                &self.ai_api_key_input,
                "API key (leave blank to keep the stored key)",
            ),
            (&self.ai_model_input, "Current model id"),
            (&self.ai_new_model_input, "Add model id, e.g. gpt-4o-mini"),
            (
                &self.ai_draft,
                "Ask the configured AI model (Enter to send)",
            ),
            (
                &self.contacts_search_input,
                "Search contacts or enter a WeChat ID",
            ),
            (&self.contact_remark_input, "Add a remark"),
            (&self.contact_request_input, "Say hello (optional)"),
            (&self.requests_search_input, "Search friend requests"),
            (&self.thread_search_input, "Search in this conversation"),
            (
                &self.global_search_input,
                "Search contacts, groups or messages",
            ),
            (&self.group_member_search_input, "Search group members"),
            (&self.mention_search_input, "Search members to mention"),
            (
                &self.support_default_prompt_input,
                "Leave empty to use the built-in prompt",
            ),
            (
                &self.support_prompt_override_input,
                "Leave empty to use the account default",
            ),
            (
                &self.support_rules_text_input,
                "Write the full message that will be sent",
            ),
            (&self.support_b3_input, "Comma separated; empty accepts all"),
            (&self.support_b4_input, "Comma separated blocklist keywords"),
            (
                &self.support_lead_summary_input,
                "Lead summary (max 80 characters)",
            ),
            (&self.support_lead_contact_input, "Masked contact"),
            (&self.support_rules_category_input, "Custom category"),
            (&self.support_group_search_input, "Search support groups"),
            (&self.bubble_in_input, "Custom hex (#rrggbb)"),
            (&self.bubble_out_input, "Custom hex (#rrggbb)"),
            (&self.add_account_alias_input, "e.g. work-account"),
        ];
        for (input, source) in placeholders {
            let text = i18n::t(source);
            input.update(cx, |state, cx| {
                state.set_placeholder(text, window, cx);
            });
        }
        self.support_draft_input.update(cx, |state, cx| {
            state.set_placeholder(i18n::t("Generate a draft or type a reply"), window, cx);
        });
        self.ai_localize_session_titles();
        if let Some(tray) = &self.tray {
            tray.refresh_labels();
        }
        cx.notify();
    }

    fn open_ai_settings(&mut self, cx: &mut Context<Self>) {
        self.active_view = RailView::Settings;
        self.settings_category = SettingsCategory::Ai;
        self.ensure_ai_config(false, cx);
        self.trace(serde_json::json!({
            "event": "view.select",
            "view": "settings.ai",
        }));
        cx.notify();
    }

    fn trace(&self, value: serde_json::Value) {
        if self.trace_enabled {
            eprintln!("[gpui-trace] {value}");
        }
    }

    fn status(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        let message = message.into();
        self.status = message.clone();
        self.toast = Some(message);
        self.toast_seq = self.toast_seq.wrapping_add(1);
        let seq = self.toast_seq;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(3200))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.toast_seq == seq && this.toast.is_some() {
                    this.toast = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn invalidate_refreshes(&mut self) {
        self.refresh_seq = self.refresh_seq.wrapping_add(1);
    }

    fn load_accounts(&mut self, cx: &mut Context<Self>) {
        let Some(hub) = self.hub.clone() else { return };
        self.accounts_seq = self.accounts_seq.wrapping_add(1);
        let seq = self.accounts_seq;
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
                        this.status(
                            trf!("Hub request failed: {}", user_error_detail(&error)),
                            cx,
                        );
                    }
                }
            });
        })
        .detach();
    }

    fn apply_accounts(&mut self, accounts: &[AccountSummary], cx: &mut Context<Self>) {
        let previous = self.state.account.clone();
        let mut accounts = accounts.to_vec();
        self.inherit_account_profiles(&mut accounts);
        self.clear_own_profile_attempts(&accounts);
        for account in &accounts {
            self.trace(serde_json::json!({
                "event": "account",
                "id": account.id,
                "authenticated": account.authenticated,
                "savedLogin": account.saved_login,
                "alias": account.alias,
                "connection": account.connection,
            }));
        }
        self.accounts = accounts.clone();
        let mut selected = self.state.set_accounts(&accounts);
        if let Some(previous_id) = previous.as_deref()
            && self.state.select_account(&accounts, previous_id)
        {
            selected = Some(previous_id.to_owned());
        }
        self.reset_account_panels(selected.as_deref(), cx);
        match selected {
            Some(id) => {
                if previous.as_deref() != Some(id.as_str()) || !self.state.is_signed_in() {
                    self.state.clear_chat();
                    self.reset_media_view();
                    self.stop_events();
                    self.invalidate_refreshes();
                }
                if self.state.is_signed_in() {
                    self.trace(serde_json::json!({
                        "event": "account.selected",
                        "id": id,
                        "signedIn": true,
                    }));
                    self.refresh(cx);
                    self.start_events(cx);
                } else {
                    self.stop_events();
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
                self.reset_media_view();
                self.stop_events();
                self.stop_login();
                self.invalidate_refreshes();
                self.trace(serde_json::json!({ "event": "accounts.empty" }));
                self.status(i18n::t("No accounts on this hub"), cx);
            }
        }
        cx.notify();
    }

    fn refresh_account_list(&mut self, cx: &mut Context<Self>) {
        let Some(hub) = self.hub.clone() else {
            return;
        };
        self.accounts_seq = self.accounts_seq.wrapping_add(1);
        let seq = self.accounts_seq;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { hub.list_accounts() })
                .await;
            let _ = this.update(cx, |this, cx| {
                if seq != this.accounts_seq {
                    return;
                }
                let Ok(accounts) = result else {
                    return;
                };
                let mut accounts = accounts;
                this.inherit_account_profiles(&mut accounts);
                this.clear_own_profile_attempts(&accounts);
                let current = this.state.account.clone();
                this.accounts = accounts.clone();
                this.state.set_accounts(&accounts);
                if let Some(current) = current.as_deref()
                    && this.state.select_account(&accounts, current)
                {
                    this.settings_account = this.state.account_summary.clone();
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn inherit_account_profiles(&self, accounts: &mut [AccountSummary]) {
        for account in accounts {
            let Some(existing) = self.accounts.iter().find(|existing| {
                existing.id == account.id
                    && account_own_username(existing) == account_own_username(account)
            }) else {
                continue;
            };
            if account.own_nickname.is_none() {
                account.own_nickname = existing.own_nickname.clone();
            }
        }
    }

    fn clear_own_profile_attempts(&mut self, accounts: &[AccountSummary]) {
        for account in accounts {
            if let Some(username) = account_own_username(account) {
                self.own_profile_attempted
                    .remove(&(account.id.clone(), username.to_owned()));
            }
        }
    }

    fn remember_account_summary(&mut self, summary: &AccountSummary) {
        let mut summary = summary.clone();
        if summary.own_nickname.is_none()
            && let Some(existing) = self.accounts.iter().find(|account| {
                account.id == summary.id
                    && account_own_username(account) == account_own_username(&summary)
            })
        {
            summary.own_nickname = existing.own_nickname.clone();
        }
        if let Some(existing) = self
            .accounts
            .iter_mut()
            .find(|account| account.id == summary.id)
        {
            *existing = summary;
        } else {
            self.accounts.push(summary);
            self.accounts.sort_by(|left, right| left.id.cmp(&right.id));
        }
    }

    pub(super) fn switch_account(&mut self, account_id: &str, cx: &mut Context<Self>) {
        if self.state.account.as_deref() == Some(account_id) {
            return;
        }
        if !self.state.select_account(&self.accounts, account_id) {
            return;
        }
        let Some(account) = self.state.account_summary.clone() else {
            return;
        };
        let display = account_display_name(&account);
        self.account_menu_open = false;
        self.translation_menu_open = false;
        self.ai_model_menu_open = false;
        self.add_account_open = false;
        self.add_account_error = None;
        self.remove_account_target = None;
        self.remove_account_error = None;
        self.stop_login();
        self.stop_events();
        self.state.clear_chat();
        self.message_result_states.clear();
        self.reset_media_view();
        self.invalidate_refreshes();
        self.reset_account_panels(Some(&account.id), cx);
        self.trace(serde_json::json!({
            "event": "account.switch",
            "id": account.id,
            "authenticated": account.authenticated,
        }));
        if account.authenticated {
            self.refresh(cx);
            self.start_events(cx);
            self.status(trf!("Switched to {}", display), cx);
        } else {
            self.active_view = RailView::Chats;
            self.status(trf!("Switched to {} — sign in to continue", display), cx);
        }
        self.set_active_view(self.active_view, cx);
        if !account.authenticated {
            self.maybe_auto_login(cx);
        }
        cx.notify();
    }

    pub(super) fn open_account_settings(&mut self, cx: &mut Context<Self>) {
        self.account_menu_open = false;
        self.add_account_open = false;
        self.remove_account_target = None;
        self.remove_account_error = None;
        self.settings_category = SettingsCategory::Account;
        self.set_active_view(RailView::Settings, cx);
    }

    pub(super) fn open_account_manager(&mut self, cx: &mut Context<Self>) {
        self.account_menu_open = false;
        self.add_account_open = false;
        self.add_account_error = None;
        self.remove_account_target = None;
        self.remove_account_error = None;
        self.active_view = RailView::Accounts;
        self.refresh_account_list(cx);
        self.trace(serde_json::json!({
            "event": "view.select",
            "view": RailView::Accounts.as_str(),
        }));
        cx.notify();
    }

    pub(super) fn open_add_account_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.hub.is_none() {
            self.status(i18n::t("No hub connected"), cx);
            return;
        }
        self.account_menu_open = false;
        self.add_account_open = true;
        self.add_account_error = None;
        self.add_account_alias_input
            .update(cx, |state, cx| state.set_value("", window, cx));
        let focus = self.add_account_alias_input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    pub(super) fn submit_add_account(&mut self, cx: &mut Context<Self>) {
        if self.account_creating {
            return;
        }
        let Some(hub) = self.hub.clone() else {
            self.add_account_error = Some(i18n::t("No hub connected"));
            cx.notify();
            return;
        };
        let alias = self
            .add_account_alias_input
            .read(cx)
            .value()
            .trim()
            .to_owned();
        if !alias.is_empty()
            && !alias
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
        {
            self.add_account_error = Some(i18n::t(
                "Use letters, numbers, hyphens and underscores only.",
            ));
            cx.notify();
            return;
        }
        if alias.chars().count() > 64 {
            self.add_account_error = Some(i18n::t("Account name must be 64 characters or fewer."));
            cx.notify();
            return;
        }
        self.account_creating = true;
        self.add_account_error = None;
        self.status(i18n::t("Creating account…"), cx);
        let requested_alias = alias.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { hub.create_account(&requested_alias) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.account_creating = false;
                match result {
                    Ok(mut account) => {
                        if account.alias.is_none() && !alias.is_empty() {
                            account.alias = Some(alias);
                        }
                        let display = account_display_name(&account);
                        let created_id = account.id.clone();
                        this.remember_account_summary(&account);
                        this.add_account_open = false;
                        this.add_account_error = None;
                        this.trace(serde_json::json!({
                            "event": "account.create",
                            "id": account.id,
                            "authenticated": account.authenticated,
                        }));
                        this.switch_account(&created_id, cx);
                        let message = if account.authenticated {
                            trf!("Switched to {}", display)
                        } else {
                            i18n::t("Account created. Scan the QR code to sign in.")
                        };
                        this.status(message, cx);
                    }
                    Err(error) => {
                        this.trace(serde_json::json!({
                            "event": "account.create.error",
                            "error": format!("{error:#}"),
                        }));
                        let message = match error
                            .downcast_ref::<HubApiError>()
                            .and_then(|api| api.code.as_deref())
                        {
                            Some("account_alias_conflict") => {
                                i18n::t("That account name is already in use.")
                            }
                            Some("invalid_request") => {
                                i18n::t("Use letters, numbers, hyphens and underscores only.")
                            }
                            _ => trf!("Could not add account: {}", user_error_detail(&error)),
                        };
                        this.add_account_error = Some(message);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn open_remove_account_dialog(&mut self, account_id: &str, cx: &mut Context<Self>) {
        if self.state.account.as_deref() == Some(account_id) {
            return;
        }
        let Some(account) = self
            .accounts
            .iter()
            .find(|account| account.id == account_id)
        else {
            return;
        };
        if account.authenticated {
            self.status(i18n::t("Log out of this account before removing it."), cx);
            return;
        }
        self.add_account_open = false;
        self.account_menu_open = false;
        self.remove_account_error = None;
        self.remove_account_target = Some(account_id.to_owned());
        cx.notify();
    }

    pub(super) fn close_remove_account_dialog(&mut self, cx: &mut Context<Self>) {
        if self.account_removing {
            return;
        }
        self.remove_account_target = None;
        self.remove_account_error = None;
        cx.notify();
    }

    pub(super) fn submit_remove_account(&mut self, cx: &mut Context<Self>) {
        if self.account_removing {
            return;
        }
        let Some(target) = self.remove_account_target.clone() else {
            return;
        };
        if self.state.account.as_deref() == Some(target.as_str()) {
            self.remove_account_target = None;
            cx.notify();
            return;
        }
        let Some(hub) = self.hub.clone() else {
            self.remove_account_error = Some(i18n::t("No hub connected"));
            cx.notify();
            return;
        };
        let display = self
            .accounts
            .iter()
            .find(|account| account.id == target)
            .map(account_display_name)
            .unwrap_or_else(|| target.clone());
        self.account_removing = true;
        self.remove_account_error = None;
        self.status(i18n::t("Removing account…"), cx);
        cx.spawn(async move |this, cx| {
            let account_id = target.clone();
            let result = cx
                .background_spawn(async move { hub.remove_account(&account_id) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.account_removing = false;
                match result {
                    Ok(_) => {
                        this.accounts.retain(|account| account.id != target);
                        let current = this.state.account.clone();
                        this.state.set_accounts(&this.accounts);
                        if let Some(current) = current.as_deref() {
                            this.state.select_account(&this.accounts, current);
                        }
                        this.settings_account = this.state.account_summary.clone();
                        this.remove_account_target = None;
                        this.remove_account_error = None;
                        this.trace(serde_json::json!({
                            "event": "account.remove",
                            "id": target,
                        }));
                        this.status(trf!("Removed {}", display), cx);
                    }
                    Err(error) => {
                        this.trace(serde_json::json!({
                            "event": "account.remove.error",
                            "error": format!("{error:#}"),
                        }));
                        let message = match error
                            .downcast_ref::<HubApiError>()
                            .and_then(|api| api.code.as_deref())
                        {
                            Some("account_sign_out_required") => {
                                i18n::t("Log out of this account before removing it.")
                            }
                            Some("operation_in_progress") => {
                                i18n::t("This account is busy. Try again when it is idle.")
                            }
                            _ => trf!("Could not remove account: {}", user_error_detail(&error)),
                        };
                        this.remove_account_error = Some(message);
                    }
                }
                cx.notify();
            });
        })
        .detach();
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
        if self.state.is_signed_in()
            && let Some(view) = self.pending_initial_view.take()
        {
            self.set_active_view(view, cx);
        }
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
                        let selected_before = this.state.selected_thread.clone();
                        let hub_ids: HashSet<String> = snapshot
                            .threads
                            .iter()
                            .map(|thread| thread.id.clone())
                            .collect();
                        this.draft_threads
                            .retain(|draft| !hub_ids.contains(&draft.id));
                        let draft_ids: HashSet<String> = this
                            .draft_threads
                            .iter()
                            .map(|draft| draft.id.clone())
                            .collect();
                        let selected_draft = selected_before
                            .as_ref()
                            .filter(|id| draft_ids.contains(*id))
                            .cloned();
                        let selected_was_same = snapshot.selected_thread == selected_draft;
                        let keep_messages = selected_draft.is_some() && !selected_was_same;
                        let mut threads = snapshot.threads;
                        for draft in this.draft_threads.iter().rev() {
                            threads.insert(0, draft.clone());
                        }
                        let selected = selected_draft.or(snapshot.selected_thread);
                        let messages = if keep_messages {
                            this.state.messages.clone()
                        } else {
                            snapshot.messages
                        };
                        this.state.apply_snapshot(threads, selected, messages);
                        this.apply_contact_names();
                        if let Some(thread) = this.active_thread().cloned() {
                            if thread.kind == "group" {
                                this.ensure_group_context(&thread.id, cx);
                            }
                            if thread.unread_count.unwrap_or(0) > 0 {
                                this.mark_thread_read(thread, cx);
                            }
                        }
                        this.load_visible_media(cx);
                        if std::env::var_os("GPUI_POC_VOICE").is_some()
                            && std::env::var_os(CONFIG_OVERRIDE).is_some()
                            && let Some(id) = this
                                .state
                                .messages
                                .iter()
                                .find(|message| message.kind == 34)
                                .map(|message| message.id.clone())
                            && this.auto_voice_played.insert(id.clone())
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
                        this.status(trf!("Refresh failed: {}", user_error_detail(&error)), cx);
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
        let thread = self
            .state
            .threads
            .iter()
            .find(|thread| thread.id == id)
            .cloned();
        if !self.state.select_thread(id) {
            if let Some(thread) = thread
                && thread.unread_count.unwrap_or(0) > 0
            {
                self.mark_thread_read(thread, cx);
            }
            return;
        }
        self.translation_menu_open = false;
        self.message_result_states.clear();
        self.reset_media_view();
        self.reset_contact_detail();
        self.groups.clear_conversation_state();
        if let Some(thread) = thread {
            if thread.kind == "group" {
                self.ensure_group_context(&thread.id, cx);
            }
            self.mark_thread_read(thread, cx);
        }
        cx.notify();
        self.refresh(cx);
    }

    fn pick_attachments(&mut self, cx: &mut Context<Self>) {
        if !self.state.is_signed_in() {
            self.status(i18n::t("Sign in before attaching files"), cx);
            return;
        }
        let receiver = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(i18n::t("Attach files").into()),
        });
        cx.spawn(async move |this, cx| {
            let chosen = receiver.await;
            let _ = this.update(cx, |this, cx| {
                let paths = match chosen {
                    Ok(Ok(Some(paths))) => paths,
                    Ok(Ok(None)) | Err(_) => {
                        this.status(i18n::t("Attachment selection cancelled"), cx);
                        return;
                    }
                    Ok(Err(error)) => {
                        this.status(
                            trf!("Attachment dialog failed: {}", user_error_detail(&error)),
                            cx,
                        );
                        return;
                    }
                };
                let mut staged = 0usize;
                for path in paths {
                    let Some(name) = path
                        .file_name()
                        .and_then(|name| name.to_str())
                        .filter(|name| !name.trim().is_empty())
                        .map(str::to_owned)
                    else {
                        continue;
                    };
                    let size = std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
                    let kind = media::outbound_kind_for_file(
                        &name,
                        Some(media::content_type_for_filename(&name)),
                    );
                    if size == 0 || size > kind.max_source_bytes() {
                        this.status(trf!("Attachment skipped: {} (size limit)", name), cx);
                        continue;
                    }
                    this.attach_seq = this.attach_seq.wrapping_add(1);
                    let id = format!("att-{}", this.attach_seq);
                    this.attachments.push(StagedAttachment {
                        id,
                        path,
                        name: name.clone(),
                        size,
                        kind,
                    });
                    staged += 1;
                    this.trace(serde_json::json!({
                        "event": "media.attach.staged",
                        "name": name,
                        "kind": kind.as_str(),
                        "bytes": size,
                    }));
                }
                if staged > 0 {
                    this.status(
                        trf!("Staged {} attachment(s); press Send to upload", staged),
                        cx,
                    );
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn remove_attachment(&mut self, id: &str) {
        self.attachments.retain(|attachment| attachment.id != id);
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.input_state.read(cx).value().trim().to_owned();
        let staged = self.attachments.len();
        if text.is_empty() && staged == 0 {
            return;
        }
        if !self.state.is_signed_in() {
            self.status(i18n::t("Sign in before sending messages"), cx);
            return;
        }
        if self.groups.send_denied {
            self.status(
                i18n::t("Sending is disabled after a permission refusal"),
                cx,
            );
            return;
        }
        let (Some(hub), Some(account), Some(thread)) = (
            self.hub.clone(),
            self.state.account.clone(),
            self.state.selected_thread.clone(),
        ) else {
            self.status(i18n::t("Select an account and a thread before sending"), cx);
            return;
        };
        let mentions = if !text.is_empty() {
            self.build_mentions_for_send(&text)
        } else {
            None
        };
        let quote = self.quote_target();
        let options = SendTextOptions {
            quote: quote.clone(),
            mentions: mentions.clone(),
            idempotency_key: None,
        };
        self.groups.reply_to = None;
        self.groups.mention_picker_open = false;
        self.groups.registered_mentions.clear();
        let attachments = std::mem::take(&mut self.attachments);
        self.input_state
            .update(cx, |state, cx| state.set_value("", window, cx));
        if !text.is_empty() {
            self.status(i18n::t("Sending…"), cx);
            self.trace(serde_json::json!({
                "event": "send.request",
                "account": account,
                "thread": thread,
                "text": text,
                "quoted": quote.is_some(),
                "mentions": mentions.as_ref().map(|mentions| serde_json::json!({
                    "all": mentions.all,
                    "userIds": mentions.user_ids,
                    "positions": mentions.positions.len(),
                })),
            }));
            let thread_for_bg = thread.clone();
            let thread_for_record = thread.clone();
            let text_for_bg = text.clone();
            let account_for_bg = account.clone();
            cx.spawn(async move |this, cx| {
                let result = cx
                    .background_spawn(async move {
                        hub.send_text_with(&account_for_bg, &thread_for_bg, &text_for_bg, options)
                    })
                    .await;
                let _ = this.update(cx, |this, cx| match result {
                    Ok(intent) => {
                        this.trace(serde_json::json!({
                            "event": "send.result",
                            "thread": thread_for_record,
                            "text": text,
                            "intent": intent.id,
                            "state": intent.state,
                            "localMessageId": intent.local_message_id,
                        }));
                        this.status(trf!("Send intent {} ({})", intent.id, intent.state), cx);
                        // A person-authored accepted send updates the human-priority
                        // anchor and cancels any queued automatic reply.
                        if matches!(intent.state.as_str(), "accepted" | "queued" | "submitting")
                            && !this.support.account.is_empty()
                        {
                            wechat_hub_client::support::human_at::record_human_message(
                                &this.support.store,
                                &this.support.account,
                                &thread_for_record,
                                Some(wechat_hub_client::support::store::now_millis()),
                            );
                            if let Some(automation) = &this.support.automation {
                                automation.send(
                                    wechat_hub_client::support::lifecycle::SupportCommand::Wake,
                                );
                            }
                        }
                        if let Some(thread) = this
                            .state
                            .threads
                            .iter()
                            .find(|thread| thread.id == thread_for_record)
                            .cloned()
                        {
                            this.mark_thread_read(thread, cx);
                        }
                        this.refresh(cx);
                    }
                    Err(error) => {
                        this.apply_send_error(&error);
                        this.trace(serde_json::json!({
                            "event": "send.error",
                            "thread": thread_for_record,
                            "text": text,
                            "error": format!("{error:#}"),
                        }));
                        this.status(trf!("Send failed: {}", user_error_detail(&error)), cx);
                    }
                });
            })
            .detach();
        }
        for attachment in attachments {
            self.send_attachment(account.clone(), thread.clone(), attachment, cx);
        }
    }

    fn send_attachment(
        &mut self,
        account: String,
        thread: String,
        attachment: StagedAttachment,
        cx: &mut Context<Self>,
    ) {
        let Some(hub) = self.hub.clone() else {
            return;
        };
        let stop = self.outbound_stop.clone();
        self.status(
            trf!(
                "Uploading {} ({})",
                attachment.name,
                i18n::t(attachment.kind.label())
            ),
            cx,
        );
        self.trace(serde_json::json!({
            "event": "media.send.request",
            "account": account,
            "thread": thread,
            "name": attachment.name,
            "kind": attachment.kind.as_str(),
            "bytes": attachment.size,
        }));
        cx.spawn(async move |this, cx| {
            let trace_account = account.clone();
            let trace_thread = thread.clone();
            let name = attachment.name.clone();
            let kind = attachment.kind;
            let result = cx
                .background_spawn(async move {
                    tasks::send_outbound_media(
                        &hub,
                        &account,
                        &thread,
                        tasks::OutboundAttachment {
                            path: &attachment.path,
                            filename: &attachment.name,
                            kind: attachment.kind,
                        },
                        tasks::OutboundMediaOptions::new(
                            Duration::from_millis(500),
                            Duration::from_secs(300),
                        ),
                        || stop.load(Ordering::Relaxed),
                    )
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(sent) => {
                        this.trace(serde_json::json!({
                            "event": "media.send.result",
                            "account": trace_account,
                            "thread": trace_thread,
                            "name": name,
                            "kind": kind.as_str(),
                            "sourceId": sent.source.id,
                            "jobId": sent.job.id,
                            "state": sent.job.state,
                            "serverMessageId": sent.job.server_message_id,
                        }));
                        this.status(trf!("Attachment sent: {} ({})", name, sent.job.state), cx);
                        this.refresh(cx);
                    }
                    Err(error) => {
                        this.trace(serde_json::json!({
                            "event": "media.send.error",
                            "account": trace_account,
                            "thread": trace_thread,
                            "name": name,
                            "kind": kind.as_str(),
                            "problem": error.problem.kind.as_str(),
                            "retryable": error.problem.retryable,
                            "code": error.problem.code,
                            "sourceId": error.source.as_ref().map(|source| source.id.clone()),
                            "jobId": error.job.as_ref().map(|job| job.id.clone()),
                            "jobState": error.job.as_ref().map(|job| job.state.clone()),
                            "detail": error.detail,
                        }));
                        this.status(
                            trf!(
                                "Attachment send failed: {}",
                                i18n::t(error.problem.kind.title())
                            ),
                            cx,
                        );
                    }
                }
                cx.notify();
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

    /// Repaints the login card once a second so the QR countdown stays live.
    fn watch_login_countdown(&self, seq: u64, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                smol::Timer::after(Duration::from_secs(1)).await;
                let keep_watching = this.update(cx, |this, cx| {
                    if seq != this.login_seq || !this.login_busy {
                        return false;
                    }
                    let counting = !this.state.is_signed_in()
                        && this.active_view != RailView::Settings
                        && this.active_view != RailView::Accounts
                        && this
                            .login_attempt
                            .as_ref()
                            .and_then(|attempt| attempt.expires_at())
                            .is_some();
                    if counting {
                        cx.notify();
                    }
                    true
                });
                if !keep_watching.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
    }

    /// Cancels the current login attempt, if any, and starts a fresh one so the
    /// login card shows a newly issued QR code.
    fn refresh_login_qr(&mut self, cx: &mut Context<Self>) {
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            self.status(i18n::t("Select an account before starting QR login"), cx);
            return;
        };
        if self.state.is_signed_in() {
            self.status(i18n::t("Account is already signed in"), cx);
            return;
        }
        if self.login_refreshing {
            return;
        }
        let previous = self
            .login_attempt
            .clone()
            .filter(|attempt| !attempt.stage().is_terminal());
        self.stop_login();
        self.login_attempt = None;
        self.login_stage = None;
        self.login_detail = None;
        self.qr_file = None;
        self.qr_generation = None;
        self.login_refreshing = true;
        self.status(i18n::t("Refreshing QR code…"), cx);
        cx.notify();
        cx.spawn(async move |this, cx| {
            if let Some(attempt) = previous {
                let hub_bg = hub.clone();
                let account_bg = account.clone();
                let _ = cx
                    .background_spawn(async move { hub_bg.cancel_login(&account_bg, &attempt.id) })
                    .await;
            }
            let _ = this.update(cx, |this, cx| {
                this.login_refreshing = false;
                this.start_login(cx);
            });
        })
        .detach();
    }

    fn start_login(&mut self, cx: &mut Context<Self>) {
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            self.status(i18n::t("Select an account before starting QR login"), cx);
            return;
        };
        if self.state.is_signed_in() {
            self.status(i18n::t("Account is already signed in"), cx);
            return;
        }
        if self.login_busy || self.login_refreshing {
            self.status(i18n::t("QR login is already in progress"), cx);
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
        self.status(i18n::t("Starting QR login…"), cx);
        self.watch_login_countdown(seq, cx);
        self.trace(serde_json::json!({
            "event": "login.start",
            "account": account,
        }));

        let (sender, receiver): (Sender<LoginMsg>, Receiver<LoginMsg>) = channel::unbounded();
        std::thread::spawn(move || {
            let result = (|| -> anyhow::Result<()> {
                let started = start_login_when_idle(&hub, &account, &stop)?;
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
                let _ = sender.send_blocking(LoginMsg::Error {
                    display: user_error_detail(&error),
                    detail: format!("{error:#}"),
                });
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
                    let suffix = detail.map(|value| trf!(" — {}", value)).unwrap_or_default();
                    match stage {
                        LoginStage::Succeeded => {
                            self.status(trf!("QR login succeeded{}", suffix), cx);
                            self.load_accounts(cx);
                        }
                        _ => self.status(
                            trf!(
                                "QR login {}{}",
                                i18n::t(stage.label()).to_lowercase(),
                                suffix
                            ),
                            cx,
                        ),
                    }
                } else {
                    let suffix = detail.map(|value| trf!(" — {}", value)).unwrap_or_default();
                    self.status(trf!("QR login: {}{}", i18n::t(stage.label()), suffix), cx);
                }
            }
            LoginMsg::Error { display, detail } => {
                self.login_busy = false;
                self.login_attempt = None;
                self.login_stage = None;
                self.login_detail = None;
                self.qr_file = None;
                self.qr_generation = None;
                if let Some(stop) = self.login_stop.take() {
                    stop.store(true, Ordering::Relaxed);
                }
                self.trace(serde_json::json!({
                    "event": "login.error",
                    "error": detail,
                }));
                self.status(trf!("QR login failed: {}", display), cx);
            }
        }
    }

    fn cancel_login(&mut self, cx: &mut Context<Self>) {
        let (Some(hub), Some(account), Some(attempt)) = (
            self.hub.clone(),
            self.state.account.clone(),
            self.login_attempt.clone(),
        ) else {
            self.status(i18n::t("No QR login to cancel"), cx);
            return;
        };
        if attempt.stage().is_terminal() {
            self.status(i18n::t("QR login has already finished"), cx);
            return;
        }
        let seq = self.login_seq;
        self.status(i18n::t("Cancelling QR login…"), cx);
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
                        this.status(
                            trf!("QR login {}", i18n::t(stage.label()).to_lowercase()),
                            cx,
                        );
                    }
                    Err(error) => {
                        this.trace(serde_json::json!({
                            "event": "login.cancel.error",
                            "error": format!("{error:#}"),
                        }));
                        this.status(trf!("Cancel failed: {}", user_error_detail(&error)), cx);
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
            Err(error) => self.status(
                trf!(
                    "Cannot store QR image: {}",
                    user_error_detail(&anyhow::Error::new(error))
                ),
                cx,
            ),
        }
    }

    fn reset_media_view(&mut self) {
        self.media_stop.store(true, Ordering::Relaxed);
        self.media_stop = Arc::new(AtomicBool::new(false));
        self.media_seq = self.media_seq.wrapping_add(1);
        self.voice_player.stop();
        self.voice_playing = None;
        self.media_images.clear();
        self.media_fetching.clear();
        self.video_anim_seq = self.video_anim_seq.wrapping_add(1);
        self.video_playback = None;
        self.auto_voice_played.clear();
        self.attachments.clear();
    }

    fn load_visible_media(&mut self, cx: &mut Context<Self>) {
        if !self.state.is_signed_in() {
            return;
        }
        let items = self
            .state
            .messages
            .iter()
            .filter_map(|message| {
                MediaViewKind::for_message(message).map(|kind| (message.id.clone(), kind))
            })
            .collect::<Vec<_>>();
        for (message_id, kind) in items {
            if self.state.media_state(&message_id).is_some() {
                continue;
            }
            match kind {
                MediaViewKind::Image | MediaViewKind::Sticker => {
                    self.load_media_image(message_id, kind, "image", cx)
                }
                MediaViewKind::Video => {
                    self.load_media_image(message_id, MediaViewKind::VideoPoster, "poster", cx)
                }
                MediaViewKind::File => self.lookup_media_file(message_id, cx),
                MediaViewKind::Voice | MediaViewKind::VideoPoster => {}
            }
        }
    }

    fn load_media_image(
        &mut self,
        message_id: String,
        kind: MediaViewKind,
        slot: &'static str,
        cx: &mut Context<Self>,
    ) {
        let key = format!("{message_id}:{slot}");
        if self.media_images.contains_key(&key) || self.media_fetching.contains(&key) {
            return;
        }
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            return;
        };
        if !self.state.is_signed_in() {
            return;
        }
        self.media_fetching.insert(key.clone());
        self.state.set_media_loading(&message_id);
        let seq = self.media_seq;
        let stop = self.media_stop.clone();
        let trace_id = message_id.clone();
        let trace_key = key.clone();
        let quality = kind.suggested_quality().as_str();
        self.trace(serde_json::json!({
            "event": "media.request",
            "messageId": trace_id,
            "kind": kind.as_str(),
            "slot": slot,
            "quality": quality,
            "allowTransfer": true,
        }));
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    tasks::fetch_message_media(
                        &hub,
                        &account,
                        &message_id,
                        kind,
                        tasks::MediaFetchOptions::new(
                            true,
                            Duration::from_millis(120),
                            Duration::from_secs(25),
                        ),
                        || stop.load(Ordering::Relaxed),
                    )
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if seq != this.media_seq {
                    return;
                }
                this.media_fetching.remove(&trace_key);
                match result {
                    Ok(MediaFetchOutcome::Ready(fetched)) => {
                        this.state
                            .set_media_ready(&trace_id, fetched.assets.clone());
                        match media_ui::decode_image(&fetched.bytes) {
                            Ok(decoded) => {
                                this.media_images.insert(trace_key.clone(), decoded.image);
                                this.trace(serde_json::json!({
                                    "event": "media.ready",
                                    "messageId": trace_id,
                                    "kind": kind.as_str(),
                                    "slot": slot,
                                    "assetId": fetched.asset.id,
                                    "contentType": fetched.asset.content_type,
                                    "bytes": fetched.bytes.len(),
                                    "width": decoded.width,
                                    "height": decoded.height,
                                }));
                                this.trace(serde_json::json!({
                                    "event": "media.image.ready",
                                    "messageId": trace_id,
                                    "kind": kind.as_str(),
                                    "slot": slot,
                                    "width": decoded.width,
                                    "height": decoded.height,
                                }));
                                let label = fetched
                                    .asset
                                    .filename
                                    .clone()
                                    .unwrap_or_else(|| slot.to_owned());
                                this.status(
                                    trf!("Media ready: {} ({} bytes)", label, fetched.bytes.len()),
                                    cx,
                                );
                            }
                            Err(error) => {
                                let problem = MediaProblem::unsupported("image_decode_failed");
                                this.state.set_media_failure(
                                    &trace_id,
                                    fetched.assets,
                                    problem.clone(),
                                );
                                this.trace(serde_json::json!({
                                    "event": "media.error",
                                    "messageId": trace_id,
                                    "kind": kind.as_str(),
                                    "slot": slot,
                                    "problem": problem.kind.as_str(),
                                    "retryable": problem.retryable,
                                    "detail": format!("{error:#}"),
                                }));
                                this.status(
                                    trf!("Image decode failed: {}", user_error_detail(&error)),
                                    cx,
                                );
                            }
                        }
                    }
                    Ok(MediaFetchOutcome::NeedsTransfer { assets }) => {
                        this.state.set_media_needs_transfer(&trace_id, assets);
                    }
                    Err(error) => {
                        let problem = error.problem.clone();
                        this.state
                            .set_media_failure(&trace_id, error.assets, problem.clone());
                        this.trace(serde_json::json!({
                            "event": "media.error",
                            "messageId": trace_id,
                            "kind": kind.as_str(),
                            "slot": slot,
                            "problem": problem.kind.as_str(),
                            "retryable": problem.retryable,
                            "detail": error.detail,
                        }));
                        this.status(trf!("Media failed: {}", i18n::t(problem.kind.title())), cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn lookup_media_file(&mut self, message_id: String, cx: &mut Context<Self>) {
        let key = format!("{message_id}:file");
        if self.media_fetching.contains(&key) {
            return;
        }
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            return;
        };
        if !self.state.is_signed_in() {
            return;
        }
        self.media_fetching.insert(key.clone());
        self.state.set_media_loading(&message_id);
        let seq = self.media_seq;
        let stop = self.media_stop.clone();
        let trace_id = message_id.clone();
        let trace_key = key.clone();
        self.trace(serde_json::json!({
            "event": "media.request",
            "messageId": trace_id,
            "kind": "file",
            "slot": "file",
            "quality": "best",
            "allowTransfer": false,
        }));
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    tasks::fetch_message_media(
                        &hub,
                        &account,
                        &message_id,
                        MediaViewKind::File,
                        tasks::MediaFetchOptions::new(
                            false,
                            Duration::from_millis(120),
                            Duration::from_secs(25),
                        ),
                        || stop.load(Ordering::Relaxed),
                    )
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if seq != this.media_seq {
                    return;
                }
                this.media_fetching.remove(&trace_key);
                match result {
                    Ok(MediaFetchOutcome::NeedsTransfer { assets }) => {
                        let metadata = media::select_file_metadata(&assets);
                        let filename = metadata.and_then(|asset| asset.filename.clone());
                        let bytes = metadata
                            .and_then(|asset| asset.byte_length.or(asset.advertised_byte_length));
                        let states = assets
                            .iter()
                            .map(|asset| asset.state.clone())
                            .collect::<Vec<_>>();
                        this.state.set_media_needs_transfer(&trace_id, assets);
                        this.trace(serde_json::json!({
                            "event": "media.lookup",
                            "messageId": trace_id,
                            "kind": "file",
                            "slot": "file",
                            "filename": filename,
                            "bytes": bytes,
                            "assetStates": states,
                        }));
                        this.status(
                            trf!("File info ready: {}", filename.as_deref().unwrap_or("file")),
                            cx,
                        );
                    }
                    Ok(MediaFetchOutcome::Ready(fetched)) => {
                        this.state
                            .set_media_ready(&trace_id, fetched.assets.clone());
                        this.trace(serde_json::json!({
                            "event": "media.lookup",
                            "messageId": trace_id,
                            "kind": "file",
                            "slot": "file",
                            "filename": fetched.asset.filename,
                            "bytes": fetched.bytes.len(),
                        }));
                    }
                    Err(error) => {
                        let problem = error.problem.clone();
                        this.state
                            .set_media_failure(&trace_id, error.assets, problem.clone());
                        this.trace(serde_json::json!({
                            "event": "media.error",
                            "messageId": trace_id,
                            "kind": "file",
                            "slot": "file",
                            "problem": problem.kind.as_str(),
                            "retryable": problem.retryable,
                            "detail": error.detail,
                        }));
                        this.status(
                            trf!("File lookup failed: {}", i18n::t(problem.kind.title())),
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn retry_media(
        &mut self,
        message_id: String,
        kind: MediaViewKind,
        slot: &'static str,
        cx: &mut Context<Self>,
    ) {
        let key = format!("{message_id}:{slot}");
        self.media_images.remove(&key);
        self.media_fetching.remove(&key);
        self.state.media.remove(&message_id);
        match kind {
            MediaViewKind::VideoPoster => {
                self.load_media_image(message_id, MediaViewKind::VideoPoster, "poster", cx)
            }
            MediaViewKind::File => self.lookup_media_file(message_id, cx),
            _ => self.load_media_image(message_id, kind, "image", cx),
        }
    }

    fn save_media_file(&mut self, message_id: String, filename: String, cx: &mut Context<Self>) {
        let key = format!("{message_id}:file");
        if self.media_fetching.contains(&key) {
            return;
        }
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            return;
        };
        if !self.state.is_signed_in() {
            return;
        }
        let start = dirs::download_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."));
        let receiver = cx.prompt_for_new_path(&start, Some(&filename));
        self.media_fetching.insert(key.clone());
        self.status(i18n::t("Choose where to save the file…"), cx);
        let seq = self.media_seq;
        let stop = self.media_stop.clone();
        let trace_id = message_id.clone();
        let trace_key = key.clone();

        enum SaveOutcome {
            Saved {
                bytes: usize,
                assets: Vec<MediaAsset>,
            },
            Failed {
                problem: MediaProblem,
                assets: Vec<MediaAsset>,
                detail: String,
            },
        }

        cx.spawn(async move |this, cx| {
            let chosen = receiver.await;
            let path = match chosen {
                Ok(Ok(Some(path))) => path,
                Ok(Ok(None)) | Err(_) => {
                    let _ = this.update(cx, |this, cx| {
                        if seq != this.media_seq {
                            return;
                        }
                        this.media_fetching.remove(&trace_key);
                        this.trace(serde_json::json!({
                            "event": "media.file.cancelled",
                            "messageId": trace_id,
                        }));
                        this.status(i18n::t("File save cancelled"), cx);
                    });
                    return;
                }
                Ok(Err(error)) => {
                    let _ = this.update(cx, |this, cx| {
                        if seq != this.media_seq {
                            return;
                        }
                        this.media_fetching.remove(&trace_key);
                        this.trace(serde_json::json!({
                            "event": "media.file.error",
                            "messageId": trace_id,
                            "detail": format!("save dialog failed: {error:#}"),
                        }));
                        this.status(
                            trf!("Save dialog failed: {}", user_error_detail(&error)),
                            cx,
                        );
                    });
                    return;
                }
            };
            let _ = this.update(cx, |this, cx| {
                if seq == this.media_seq {
                    this.status(i18n::t("Downloading file…"), cx);
                }
            });
            let result = cx
                .background_spawn(async move {
                    let outcome = match tasks::fetch_message_media(
                        &hub,
                        &account,
                        &message_id,
                        MediaViewKind::File,
                        tasks::MediaFetchOptions::new(
                            true,
                            Duration::from_millis(120),
                            Duration::from_secs(30),
                        ),
                        || stop.load(Ordering::Relaxed),
                    ) {
                        Ok(MediaFetchOutcome::Ready(fetched)) => *fetched,
                        Ok(MediaFetchOutcome::NeedsTransfer { assets }) => {
                            return SaveOutcome::Failed {
                                problem: MediaProblem::new(
                                    MediaProblemKind::Unavailable,
                                    false,
                                    Some("media_not_ready".into()),
                                ),
                                assets,
                                detail: "download returned metadata only".into(),
                            };
                        }
                        Err(error) => {
                            return SaveOutcome::Failed {
                                problem: error.problem,
                                assets: error.assets,
                                detail: error.detail,
                            };
                        }
                    };
                    let bytes = outcome.bytes.len();
                    match std::fs::write(&path, &outcome.bytes) {
                        Ok(()) => SaveOutcome::Saved {
                            bytes,
                            assets: outcome.assets,
                        },
                        Err(error) => SaveOutcome::Failed {
                            problem: MediaProblem::new(
                                MediaProblemKind::Unavailable,
                                true,
                                Some("file_save_failed".into()),
                            ),
                            assets: outcome.assets,
                            detail: trf!("cannot write file: {}", error),
                        },
                    }
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if seq != this.media_seq {
                    return;
                }
                this.media_fetching.remove(&trace_key);
                match result {
                    SaveOutcome::Saved { bytes, assets } => {
                        this.state.set_media_ready(&trace_id, assets);
                        this.trace(serde_json::json!({
                            "event": "media.file.saved",
                            "messageId": trace_id,
                            "bytes": bytes,
                        }));
                        this.status(trf!("File saved ({} bytes)", bytes), cx);
                    }
                    SaveOutcome::Failed {
                        problem,
                        assets,
                        detail,
                    } => {
                        this.state
                            .set_media_failure(&trace_id, assets, problem.clone());
                        this.trace(serde_json::json!({
                            "event": "media.file.error",
                            "messageId": trace_id,
                            "problem": problem.kind.as_str(),
                            "retryable": problem.retryable,
                            "detail": detail,
                        }));
                        this.status(
                            trf!("File save failed: {}", i18n::t(problem.kind.title())),
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn play_voice(&mut self, message_id: String, cx: &mut Context<Self>) {
        if self.voice_playing.as_deref() == Some(message_id.as_str()) {
            self.voice_player.stop();
            self.voice_playing = None;
            self.status(i18n::t("Voice stopped"), cx);
            cx.notify();
            return;
        }
        let key = format!("{message_id}:voice");
        if self.media_fetching.contains(&key) {
            return;
        }
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            self.status(i18n::t("Select an account before playing voice"), cx);
            return;
        };
        if !self.state.is_signed_in() {
            self.status(i18n::t("Sign in before playing voice"), cx);
            return;
        }
        if self.voice_playing.take().is_some() {
            self.voice_player.stop();
        }
        self.media_fetching.insert(key.clone());
        self.status(i18n::t("Loading voice media…"), cx);
        let seq = self.media_seq;
        let stop = self.media_stop.clone();
        let trace_id = message_id.clone();
        let trace_key = key.clone();
        self.trace(serde_json::json!({
            "event": "media.request",
            "messageId": trace_id,
            "kind": "voice",
            "slot": "voice",
            "quality": "best",
            "allowTransfer": true,
        }));
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    tasks::fetch_message_media(
                        &hub,
                        &account,
                        &message_id,
                        MediaViewKind::Voice,
                        tasks::MediaFetchOptions::new(
                            true,
                            Duration::from_millis(120),
                            Duration::from_secs(25),
                        ),
                        || stop.load(Ordering::Relaxed),
                    )
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if seq != this.media_seq {
                    return;
                }
                this.media_fetching.remove(&trace_key);
                match result {
                    Ok(MediaFetchOutcome::Ready(fetched)) => {
                        this.trace(serde_json::json!({
                            "event": "voice.loaded",
                            "messageId": trace_id,
                            "assetId": fetched.asset.id,
                            "contentType": fetched.asset.content_type,
                            "bytes": fetched.bytes.len(),
                        }));
                        match this.voice_player.play(&fetched.bytes) {
                            Ok(()) => {
                                this.voice_playing = Some(trace_id.clone());
                                this.watch_voice_playback(trace_id.clone(), cx);
                                this.trace(serde_json::json!({
                                    "event": "voice.played",
                                    "messageId": trace_id,
                                    "bytes": fetched.bytes.len(),
                                }));
                                this.status(i18n::t("Playing voice"), cx);
                            }
                            Err(error) => {
                                this.voice_player.stop();
                                this.voice_playing = None;
                                this.trace(serde_json::json!({
                                    "event": "voice.playback_unavailable",
                                    "messageId": trace_id,
                                    "detail": format!("{error:#}"),
                                }));
                                this.status(
                                    trf!(
                                        "Audio playback unavailable: {}",
                                        user_error_detail(&error)
                                    ),
                                    cx,
                                );
                            }
                        }
                    }
                    Ok(MediaFetchOutcome::NeedsTransfer { .. }) => {
                        this.status(i18n::t("Voice download is not ready"), cx);
                    }
                    Err(error) => {
                        let problem = error.problem.clone();
                        this.trace(serde_json::json!({
                            "event": "voice.error",
                            "messageId": trace_id,
                            "problem": problem.kind.as_str(),
                            "retryable": problem.retryable,
                            "detail": error.detail,
                        }));
                        this.status(
                            trf!("Voice load failed: {}", i18n::t(problem.kind.title())),
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn watch_voice_playback(&self, message_id: String, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                smol::Timer::after(Duration::from_millis(180)).await;
                let keep_watching = this.update(cx, |this, cx| {
                    if this.voice_playing.as_deref() != Some(message_id.as_str()) {
                        return false;
                    }
                    if this.voice_player.is_playing() {
                        return true;
                    }
                    this.voice_playing = None;
                    cx.notify();
                    false
                });
                if !keep_watching.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
    }

    fn set_translate_target(&mut self, target: String, cx: &mut Context<Self>) {
        self.translation_menu_open = false;
        if !ui_settings::is_translation_language(&target) {
            return;
        }
        if self.ui_settings.translate_target == target {
            cx.notify();
            return;
        }
        self.ui_settings.translate_target = target.clone();
        for state in self.message_result_states.values_mut() {
            state.translation_error = None;
        }
        ui_settings::save(&self.ui_settings);
        let label = i18n::t(ui_settings::translation_language_label(&target));
        self.status(trf!("Translation language: {}", label), cx);
    }

    /// Turn a voice note into text with WeChat's own transcription.
    fn transcribe_voice_message(&mut self, message_id: String, cx: &mut Context<Self>) {
        if self
            .message_result_states
            .get(&message_id)
            .is_some_and(|state| state.transcribing)
        {
            return;
        }
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            self.status(i18n::t("Select an account before transcribing"), cx);
            return;
        };
        if !self.state.is_signed_in() {
            self.status(i18n::t("Sign in before transcribing"), cx);
            return;
        }
        {
            let state = self
                .message_result_states
                .entry(message_id.clone())
                .or_default();
            state.transcribing = true;
            state.transcript_error = None;
        }
        self.status(i18n::t("Transcribing voice message…"), cx);
        self.trace(serde_json::json!({
            "event": "transcript.request",
            "messageId": message_id,
        }));
        let trace_id = message_id.clone();
        let trace_account = account.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { hub.transcribe_message(&account, &message_id) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.state.account.as_deref() != Some(trace_account.as_str()) {
                    return;
                }
                let error_to_show = {
                    let state = this
                        .message_result_states
                        .entry(trace_id.clone())
                        .or_default();
                    state.transcribing = false;
                    match &result {
                        Ok(_) => {
                            state.transcript_error = None;
                            None
                        }
                        Err(error) => {
                            let text = message_action_error_text(error, "Transcription failed");
                            state.transcript_error = Some(text.clone());
                            Some(text)
                        }
                    }
                };
                match result {
                    Ok(transcript) => {
                        if let Some(message) = this
                            .state
                            .messages
                            .iter_mut()
                            .find(|item| item.id == trace_id)
                        {
                            message.transcript = Some(transcript.clone());
                        }
                        this.collapsed_transcripts.remove(&trace_id);
                        let done =
                            transcript.status == "done" && !transcript.text.trim().is_empty();
                        this.trace(serde_json::json!({
                            "event": "transcript.result",
                            "messageId": trace_id,
                            "status": transcript.status,
                            "textLength": transcript.text.chars().count(),
                        }));
                        this.status(
                            if done {
                                i18n::t("Voice message transcribed")
                            } else {
                                i18n::t("No speech was recognized in this voice message")
                            },
                            cx,
                        );
                    }
                    Err(error) => {
                        this.trace(serde_json::json!({
                            "event": "transcript.error",
                            "messageId": trace_id,
                            "error": format!("{error:#}"),
                        }));
                        if let Some(text) = error_to_show {
                            this.status(text, cx);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Translate a message with WeChat's own translation into the language
    /// chosen in the chat header.
    fn translate_message(&mut self, message_id: String, cx: &mut Context<Self>) {
        if self
            .message_result_states
            .get(&message_id)
            .is_some_and(|state| state.translating)
        {
            return;
        }
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            self.status(i18n::t("Select an account before translating"), cx);
            return;
        };
        if !self.state.is_signed_in() {
            self.status(i18n::t("Sign in before translating"), cx);
            return;
        }
        let target = self.ui_settings.translate_target.clone();
        if !ui_settings::is_translation_language(&target) {
            return;
        }
        {
            let state = self
                .message_result_states
                .entry(message_id.clone())
                .or_default();
            state.translating = true;
            state.translation_error = None;
        }
        let label = i18n::t(ui_settings::translation_language_label(&target));
        self.status(trf!("Translating to {}…", label), cx);
        self.trace(serde_json::json!({
            "event": "translation.request",
            "messageId": message_id,
            "to": target,
        }));
        let trace_id = message_id.clone();
        let trace_account = account.clone();
        let trace_target = target.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(
                    async move { hub.translate_message(&account, &message_id, &target) },
                )
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.state.account.as_deref() != Some(trace_account.as_str()) {
                    return;
                }
                // A target chosen after this request started makes its failure
                // stale: the old error would explain the new language.
                let target_unchanged = this.ui_settings.translate_target == trace_target;
                let error_to_show = {
                    let state = this
                        .message_result_states
                        .entry(trace_id.clone())
                        .or_default();
                    state.translating = false;
                    match &result {
                        Ok(_) => {
                            state.translation_error = None;
                            None
                        }
                        Err(_) if !target_unchanged => None,
                        Err(error) => {
                            let text = message_action_error_text(error, "Translation failed");
                            state.translation_error = Some(text.clone());
                            Some(text)
                        }
                    }
                };
                match result {
                    Ok(translation) => {
                        if let Some(message) = this
                            .state
                            .messages
                            .iter_mut()
                            .find(|item| item.id == trace_id)
                        {
                            message.translation = Some(translation.clone());
                        }
                        this.trace(serde_json::json!({
                            "event": "translation.result",
                            "messageId": trace_id,
                            "to": translation.to,
                        }));
                        let label = if translation.to.is_empty() {
                            String::new()
                        } else {
                            i18n::t(ui_settings::translation_language_label(&translation.to))
                        };
                        this.status(
                            if label.is_empty() {
                                i18n::t("Message translated")
                            } else {
                                trf!("Translated to {}", label)
                            },
                            cx,
                        );
                    }
                    Err(error) => {
                        this.trace(serde_json::json!({
                            "event": "translation.error",
                            "messageId": trace_id,
                            "error": format!("{error:#}"),
                        }));
                        if let Some(text) = error_to_show {
                            this.status(text, cx);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Remove the translation saved with a message.
    fn clear_message_translation(&mut self, message_id: String, cx: &mut Context<Self>) {
        if self
            .message_result_states
            .get(&message_id)
            .is_some_and(|state| state.clearing_translation)
        {
            return;
        }
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            self.status(i18n::t("Select an account before translating"), cx);
            return;
        };
        if !self.state.is_signed_in() {
            self.status(i18n::t("Sign in before translating"), cx);
            return;
        }
        {
            let state = self
                .message_result_states
                .entry(message_id.clone())
                .or_default();
            state.clearing_translation = true;
            state.translation_error = None;
        }
        self.status(i18n::t("Clearing translation…"), cx);
        let trace_id = message_id.clone();
        let trace_account = account.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(
                    async move { hub.clear_message_translation(&account, &message_id) },
                )
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.state.account.as_deref() != Some(trace_account.as_str()) {
                    return;
                }
                let error_to_show = {
                    let state = this
                        .message_result_states
                        .entry(trace_id.clone())
                        .or_default();
                    state.clearing_translation = false;
                    match &result {
                        Ok(_) => {
                            state.translation_error = None;
                            None
                        }
                        Err(error) => {
                            let text =
                                message_action_error_text(error, "Could not clear the translation");
                            state.translation_error = Some(text.clone());
                            Some(text)
                        }
                    }
                };
                match result {
                    Ok(_) => {
                        if let Some(message) = this
                            .state
                            .messages
                            .iter_mut()
                            .find(|item| item.id == trace_id)
                        {
                            message.translation = None;
                        }
                        this.trace(serde_json::json!({
                            "event": "translation.cleared",
                            "messageId": trace_id,
                        }));
                        this.status(i18n::t("Translation cleared"), cx);
                    }
                    Err(error) => {
                        this.trace(serde_json::json!({
                            "event": "translation.clear_error",
                            "messageId": trace_id,
                            "error": format!("{error:#}"),
                        }));
                        if let Some(text) = error_to_show {
                            this.status(text, cx);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn stop_video_playback(&mut self) {
        self.video_playback = None;
        self.video_anim_seq = self.video_anim_seq.wrapping_add(1);
    }

    fn set_video_playback(
        &mut self,
        message_id: Option<String>,
        frames: Vec<Arc<RenderImage>>,
        label: String,
        cx: &mut Context<Self>,
    ) {
        let count = frames.len();
        self.video_playback = Some(VideoPlayback {
            message_id,
            frames,
            frame: 0,
            label,
        });
        self.video_anim_seq = self.video_anim_seq.wrapping_add(1);
        if count < 2 {
            return;
        }
        let seq = self.video_anim_seq;
        cx.spawn(async move |this, cx| {
            loop {
                smol::Timer::after(Duration::from_millis(1000 / video::FPS as u64)).await;
                let alive = this.update(cx, |this, cx| {
                    if seq != this.video_anim_seq {
                        return false;
                    }
                    let Some(playback) = this.video_playback.as_mut() else {
                        return false;
                    };
                    if playback.frames.len() < 2 {
                        return false;
                    }
                    playback.frame = (playback.frame + 1) % playback.frames.len();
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

    fn load_video(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let label = path.display().to_string();
        self.status(trf!("Decoding video {}", label), cx);
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { video::decode_frames(&path) })
                .await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(frames) => {
                    let count = frames.len();
                    this.set_video_playback(None, frames, label, cx);
                    this.status(trf!("Video spike: {} frames", count), cx);
                }
                Err(error) => this.status(
                    trf!("Video decode failed: {}", user_error_detail(&error)),
                    cx,
                ),
            });
        })
        .detach();
    }

    fn play_message_video(&mut self, message_id: String, cx: &mut Context<Self>) {
        if self
            .video_playback
            .as_ref()
            .and_then(|playback| playback.message_id.as_deref())
            == Some(message_id.as_str())
        {
            self.stop_video_playback();
            self.status(i18n::t("Video stopped"), cx);
            return;
        }
        let key = format!("{message_id}:video");
        if self.media_fetching.contains(&key) {
            self.status(i18n::t("Video is already loading"), cx);
            return;
        }
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            self.status(i18n::t("Select an account before playing video"), cx);
            return;
        };
        if !self.state.is_signed_in() {
            self.status(i18n::t("Sign in before playing video"), cx);
            return;
        }
        self.stop_video_playback();
        self.media_fetching.insert(key.clone());
        self.status(i18n::t("Loading video…"), cx);
        let seq = self.media_seq;
        let stop = self.media_stop.clone();
        let trace_id = message_id.clone();
        let trace_key = key.clone();
        self.trace(serde_json::json!({
            "event": "video.request",
            "messageId": trace_id,
        }));
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let fetched = match tasks::fetch_message_media(
                        &hub,
                        &account,
                        &message_id,
                        MediaViewKind::Video,
                        tasks::MediaFetchOptions::new(
                            true,
                            Duration::from_millis(120),
                            Duration::from_secs(30),
                        ),
                        || stop.load(Ordering::Relaxed),
                    ) {
                        Ok(MediaFetchOutcome::Ready(fetched)) => *fetched,
                        Ok(MediaFetchOutcome::NeedsTransfer { .. }) => {
                            return Err("media_not_ready".to_owned());
                        }
                        Err(error) => {
                            return Err(format!(
                                "{}: {}",
                                error.problem.kind.as_str(),
                                error.detail
                            ));
                        }
                    };
                    let bytes = fetched.bytes.len();
                    let decoded = (|| -> anyhow::Result<Vec<Arc<RenderImage>>> {
                        let mut file = NamedTempFile::with_suffix(".mp4")?;
                        file.write_all(&fetched.bytes)?;
                        file.flush()?;
                        video::decode_frames(file.path())
                    })();
                    match decoded {
                        Ok(frames) => Ok((bytes, frames)),
                        Err(error) => Err(format!("video_decode_failed: {error:#}")),
                    }
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if seq != this.media_seq {
                    return;
                }
                this.media_fetching.remove(&trace_key);
                match result {
                    Ok((bytes, frames)) => {
                        let count = frames.len();
                        this.set_video_playback(
                            Some(trace_id.clone()),
                            frames,
                            i18n::t("Message video"),
                            cx,
                        );
                        this.trace(serde_json::json!({
                            "event": "video.ready",
                            "messageId": trace_id,
                            "kind": "video",
                            "slot": "video",
                            "bytes": bytes,
                            "frames": count,
                        }));
                        this.status(trf!("Video ready: {} frames", count), cx);
                    }
                    Err(error) => {
                        this.trace(serde_json::json!({
                            "event": "video.error",
                            "messageId": trace_id,
                            "detail": error,
                        }));
                        this.status(i18n::t("Video load failed"), cx);
                    }
                }
                cx.notify();
            });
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
        // No stream means no incoming events and no wake source, so the
        // account's support automation stops with it.
        self.support.stop_automation();
    }

    /// Forwards hub SSE frames from a dedicated OS thread into the foreground.
    fn start_events(&mut self, cx: &mut Context<Self>) {
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            return;
        };
        self.stop_events();
        // Start the automatic takeover for this account before the stream
        // opens, so no event can arrive without its executor.
        self.support_ensure_automation(&self.hub.clone(), Some(&account), cx);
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
                    let _ = sender.send_blocking(StreamMsg::Error {
                        display: user_error_detail(error),
                        detail: format!("{error:#}"),
                    });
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
                    self.status(i18n::t("Event stream reconnected"), cx);
                    self.refresh(cx);
                } else {
                    cx.notify();
                }
            }
            StreamMsg::Error { display, detail } => {
                let event = WechatEvent::stream_error(&anyhow::anyhow!(detail.clone()));
                let _ = self.state.record_event(&event);
                self.stream_status = "reconnecting".into();
                self.trace(serde_json::json!({
                    "event": "stream.error",
                    "detail": detail,
                }));
                self.status(
                    trf!("Event stream disconnected ({}); reconnecting", display),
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
                    if self.active_view != RailView::Support {
                        self.status(trf!("Send {}: {}", id, state), cx);
                    }
                    self.support_on_send_update(&event);
                }
                self.trace(serde_json::json!({
                    "event": "stream.event",
                    "cursor": event.cursor,
                    "kind": event.kind,
                    "data": event.data,
                }));
                self.support_on_message_event(&event, cx);
                self.support_on_stream_wake();
                match effect {
                    EventEffect::Refresh => self.refresh(cx),
                    EventEffect::Redraw => cx.notify(),
                }
            }
        }
    }
}

impl ChatView {
    fn render_login_screen(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let attempt = self.login_attempt.as_ref();
        let stage = attempt.map(|attempt| self.login_stage.unwrap_or_else(|| attempt.stage()));
        let in_progress = stage.is_some_and(|stage| !stage.is_terminal());
        let qr_path = self.qr_file.as_ref().map(|file| file.path().to_path_buf());
        let detail = self
            .login_detail
            .clone()
            .or_else(|| attempt.and_then(|attempt| attempt.detail().map(str::to_owned)));
        let can_start = !in_progress && !self.login_busy && !self.login_refreshing;
        let detail = detail.map(|detail| match detail.as_str() {
            "attempt_deadline" => i18n::t("QR code timed out; generate a new one"),
            _ => detail,
        });
        let countdown = in_progress
            .then(|| attempt.and_then(|attempt| attempt.expires_at()))
            .flatten()
            .and_then(login_countdown_label);

        let brand = v_flex()
            .max_w(px(460.))
            .child(
                img(assets::BRAND_LOGO_PNG)
                    .size(px(56.))
                    .mb(px(22.))
                    .object_fit(ObjectFit::Contain),
            )
            .child(
                div()
                    .text_3xl()
                    .font_weight(FontWeight::BOLD)
                    .line_height(relative(1.22))
                    .child(i18n::t("Put your WeChat conversations in one workbench")),
            )
            .child(
                div()
                    .mt(px(16.))
                    .max_w(px(380.))
                    .text_size(px(13.5))
                    .line_height(relative(1.75))
                    .text_color(theme::muted())
                    .child(i18n::t(
                        "Scan to sign in. Each account stays separate, with its own local data.",
                    )),
            )
            .child(
                v_flex().mt(px(26.)).gap(px(10.)).children(
                    [
                        i18n::t("Separate sign-in and runtime per account"),
                        i18n::t("Isolated local data that never mixes"),
                        i18n::t("Live syncing of messages and chats after sign-in"),
                    ]
                    .into_iter()
                    .map(|line| {
                        h_flex()
                            .gap(px(9.))
                            .text_size(px(12.5))
                            .text_color(theme::text_soft())
                            .child(
                                Icon::new(IconName::Check)
                                    .size(px(13.))
                                    .text_color(theme::success()),
                            )
                            .child(line)
                    }),
                ),
            );

        let mut card_body = v_flex().gap(px(10.)).items_center();
        if let Some(path) = qr_path {
            card_body = card_body.child(
                div()
                    .p(px(8.))
                    .rounded(px(12.))
                    .bg(theme::white())
                    .child(img(path).size(px(200.)).object_fit(ObjectFit::Contain)),
            );
        } else {
            card_body = card_body.child(
                div()
                    .size(px(168.))
                    .rounded(px(18.))
                    .bg(theme::panel_soft())
                    .border_1()
                    .border_color(theme::border())
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(theme::muted_soft())
                    .child(Icon::new(IconName::QrCode).size(px(64.))),
            );
        }
        if let Some(stage) = stage {
            card_body = card_body.child(
                div()
                    .text_size(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text())
                    .child(i18n::t(stage.label())),
            );
        }
        if let Some(detail) = detail {
            card_body = card_body.child(
                div()
                    .text_size(px(12.))
                    .text_color(theme::muted())
                    .text_center()
                    .child(detail),
            );
        }
        if let Some(countdown) = countdown {
            card_body = card_body.child(
                div()
                    .text_size(px(11.))
                    .text_color(theme::muted_soft())
                    .child(countdown),
            );
        }
        card_body = card_body.child(
            h_flex()
                .w_full()
                .gap(px(8.))
                .justify_center()
                .when(can_start, |this| {
                    this.child(
                        Button::new("login-start")
                            .label(i18n::t("Generate QR code"))
                            .primary()
                            .icon(IconName::QrCode)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.account_menu_open = false;
                                this.start_login(cx)
                            })),
                    )
                })
                .when(in_progress, |this| {
                    this.child(
                        Button::new("login-cancel")
                            .label(i18n::t("Cancel login"))
                            .outline()
                            .on_click(cx.listener(|this, _, _, cx| this.cancel_login(cx))),
                    )
                })
                .child(
                    Button::new("login-refresh")
                        .label(if self.login_refreshing {
                            i18n::t("Refreshing…")
                        } else {
                            i18n::t("Refresh QR code")
                        })
                        .ghost()
                        .icon(IconName::RefreshCw)
                        .on_click(cx.listener(|this, _, _, cx| this.refresh_login_qr(cx))),
                ),
        );

        let card = v_flex()
            .w(px(396.))
            .p(px(20.))
            .gap(px(14.))
            .rounded(px(18.))
            .border_1()
            .border_color(theme::border_strong())
            .bg(theme::panel())
            .child(
                div()
                    .w_full()
                    .text_size(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text())
                    .child(i18n::t("WeChat sign-in")),
            )
            .child(card_body);

        let current_locale = i18n::locale();
        let light = self.ui_settings.is_light();
        let settings_view = cx.entity().downgrade();
        let view_for_open = settings_view.clone();
        let settings_trigger = Button::new("login-basic-settings")
            .icon(IconName::SlidersHorizontal)
            .label(i18n::t("Basic settings"))
            .ghost()
            .small()
            .rounded(px(11.))
            .border_1()
            .border_color(theme::border())
            .bg(theme::panel_glass())
            .text_color(if self.basic_settings_open {
                theme::accent()
            } else {
                theme::text_soft()
            });
        let basic_settings = div().absolute().top(px(18.)).right(px(20.)).child(
            Popover::new("login-basic-settings-popover")
                .appearance(false)
                .overlay_closable(true)
                .anchor(Anchor::TopRight)
                .offset(px(6.))
                .open(self.basic_settings_open)
                .trigger(settings_trigger)
                .on_open_change(move |open, _, cx| {
                    let view = view_for_open.clone();
                    let _ = view.update(cx, |this, cx| {
                        if this.basic_settings_open != *open {
                            this.basic_settings_open = *open;
                            cx.notify();
                        }
                    });
                })
                .content(move |_, _, _| {
                    basic_settings_panel(light, current_locale, settings_view.clone())
                }),
        );

        div()
            .size_full()
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme::chat_backdrop())
            .child(basic_settings)
            .child(
                h_flex()
                    .w_full()
                    .max_w(px(1060.))
                    .gap(px(56.))
                    .justify_center()
                    .items_center()
                    .child(brand)
                    .child(card),
            )
    }

    fn render_video(&self) -> Option<impl IntoElement + use<>> {
        let playback = self
            .video_playback
            .as_ref()
            .filter(|playback| playback.message_id.is_none())?;
        let frame = playback.frames.get(playback.frame)?.clone();
        let label = trf!(
            "{} — frame {}/{}",
            playback.label,
            playback.frame + 1,
            playback.frames.len()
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

    fn render_media_block(
        &self,
        message: &wechat_hub_client::Message,
        kind: MediaViewKind,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let colors = cx.theme().colors;
        let id = message.id.clone();
        let id_for_retry = id.clone();
        let block = div().flex().flex_col().gap_1();
        match kind {
            MediaViewKind::Image | MediaViewKind::Sticker => {
                let key = format!("{id}:image");
                if let Some(image) = self.media_images.get(&key).cloned() {
                    let edge = if kind == MediaViewKind::Sticker {
                        160.
                    } else {
                        360.
                    };
                    block.child(
                        img(image)
                            .max_w(px(edge))
                            .max_h(px(edge))
                            .rounded_md()
                            .object_fit(ObjectFit::Contain),
                    )
                } else if let Some(problem) = self.state.media_problem(&id).cloned() {
                    let retry_kind = kind;
                    let retry_id = id_for_retry.clone();
                    block
                        .child(Label::new(i18n::t(problem.kind.title())))
                        .child(
                            div()
                                .text_xs()
                                .text_color(colors.muted_foreground)
                                .child(Label::new(i18n::t(problem.kind.hint()))),
                        )
                        .when(problem.retryable, |this| {
                            this.child(
                                Button::new(SharedString::from(format!("{id}-retry-media")))
                                    .label(i18n::t("Retry"))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.retry_media(retry_id.clone(), retry_kind, "image", cx)
                                    })),
                            )
                        })
                } else {
                    block.child(div().text_sm().text_color(colors.muted_foreground).child(
                        Label::new(if kind == MediaViewKind::Sticker {
                            i18n::t("Loading sticker…")
                        } else {
                            i18n::t("Loading image…")
                        }),
                    ))
                }
            }
            MediaViewKind::Video => {
                let playing = self
                    .video_playback
                    .as_ref()
                    .is_some_and(|playback| playback.message_id.as_deref() == Some(id.as_str()));
                if playing {
                    let playback = self
                        .video_playback
                        .as_ref()
                        .expect("checked active video playback");
                    let frame = playback.frames.get(playback.frame).cloned();
                    let label = trf!(
                        "{} — frame {}/{}",
                        playback.label,
                        playback.frame + 1,
                        playback.frames.len()
                    );
                    block
                        .when_some(frame, |this, frame| {
                            this.child(
                                img(frame)
                                    .w(px(video::WIDTH as f32))
                                    .h(px(video::HEIGHT as f32))
                                    .rounded_md()
                                    .object_fit(ObjectFit::Contain),
                            )
                        })
                        .child(
                            div()
                                .text_xs()
                                .text_color(colors.muted_foreground)
                                .child(Label::new(label)),
                        )
                        .child(
                            Button::new(SharedString::from(format!("{id}-video-stop")))
                                .label(i18n::t("Stop video"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.stop_video_playback();
                                    this.status(i18n::t("Video stopped"), cx);
                                })),
                        )
                } else {
                    let poster_key = format!("{id}:poster");
                    let play_id = id.clone();
                    let busy = self.media_fetching.contains(&format!("{id}:video"));
                    let retry_id = id_for_retry;
                    let poster = self.media_images.get(&poster_key).cloned();
                    let problem = self.state.media_problem(&id).cloned();
                    if let Some(poster) = poster {
                        block.child(
                            img(poster)
                                .max_w(px(video::WIDTH as f32))
                                .max_h(px(video::HEIGHT as f32))
                                .rounded_md()
                                .object_fit(ObjectFit::Contain),
                        )
                    } else if let Some(problem) = problem.clone() {
                        block
                            .child(Label::new(i18n::t(problem.kind.title())))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(colors.muted_foreground)
                                    .child(Label::new(i18n::t(problem.kind.hint()))),
                            )
                            .when(problem.retryable, |this| {
                                this.child(
                                    Button::new(SharedString::from(format!("{id}-retry-poster")))
                                        .label(i18n::t("Retry preview"))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.retry_media(
                                                retry_id.clone(),
                                                MediaViewKind::VideoPoster,
                                                "poster",
                                                cx,
                                            )
                                        })),
                                )
                            })
                    } else {
                        block.child(
                            div()
                                .text_sm()
                                .text_color(colors.muted_foreground)
                                .child(Label::new(i18n::t("Loading video preview…"))),
                        )
                    }
                    .child(
                        Button::new(SharedString::from(format!("{id}-video-play")))
                            .label(if busy {
                                i18n::t("Loading video…")
                            } else {
                                i18n::t("Play video")
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.play_message_video(play_id.clone(), cx)
                            })),
                    )
                }
            }
            MediaViewKind::File => {
                let meta = media::select_file_metadata(self.state.media_assets(&id));
                let problem = self.state.media_problem(&id).cloned();
                let filename = meta
                    .and_then(|asset| asset.filename.clone())
                    .filter(|name| !name.trim().is_empty())
                    .unwrap_or_else(|| i18n::t("File"));
                let size =
                    meta.and_then(|asset| asset.byte_length.or(asset.advertised_byte_length));
                let busy = self.media_fetching.contains(&format!("{id}:file"));
                if meta.is_some() || problem.is_some() {
                    let save_id = id.clone();
                    let save_name = filename.clone();
                    let retry_id = id_for_retry;
                    let can_save =
                        meta.is_some() && problem.as_ref().is_none_or(|problem| problem.retryable);
                    block
                        .child(Label::new(trf!("File: {}", filename)))
                        .when_some(size, |this, size| {
                            this.child(
                                div()
                                    .text_xs()
                                    .text_color(colors.muted_foreground)
                                    .child(Label::new(format_bytes(size))),
                            )
                        })
                        .when_some(problem.clone(), |this, problem| {
                            this.child(Label::new(i18n::t(problem.kind.title()))).child(
                                div()
                                    .text_xs()
                                    .text_color(colors.muted_foreground)
                                    .child(Label::new(i18n::t(problem.kind.hint()))),
                            )
                        })
                        .when(can_save, |this| {
                            this.child(
                                Button::new(SharedString::from(format!("{id}-save-file")))
                                    .label(if busy {
                                        i18n::t("Saving…")
                                    } else {
                                        i18n::t("Save file…")
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.save_media_file(save_id.clone(), save_name.clone(), cx)
                                    })),
                            )
                        })
                        .when(
                            problem.as_ref().is_some_and(|problem| problem.retryable),
                            |this| {
                                this.child(
                                    Button::new(SharedString::from(format!("{id}-retry-file")))
                                        .label(i18n::t("Retry file info"))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.retry_media(
                                                retry_id.clone(),
                                                MediaViewKind::File,
                                                "file",
                                                cx,
                                            )
                                        })),
                                )
                            },
                        )
                } else {
                    block.child(
                        div()
                            .text_sm()
                            .text_color(colors.muted_foreground)
                            .child(Label::new(i18n::t("Loading file info…"))),
                    )
                }
            }
            MediaViewKind::Voice | MediaViewKind::VideoPoster => block,
        }
    }

    fn icon_button(&self, id: &'static str, icon: IconName, tip: String) -> Button {
        Button::new(id)
            .icon(icon)
            .ghost()
            .rounded(px(10.))
            .size(px(32.))
            .tooltip(tip)
            .text_color(theme::muted())
    }

    /// A compact voice bar with a separate transcript block below it. The
    /// voice bar plays or stops on click and opens message actions on right
    /// click, matching WeChat's voice-message interaction.
    fn render_voice_message(
        &self,
        message: &wechat_hub_client::Message,
        key: &str,
        outgoing: bool,
        grouped: bool,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let result_state = self
            .message_result_states
            .get(&message.id)
            .cloned()
            .unwrap_or_default();
        let loading_audio = self
            .media_fetching
            .contains(&format!("{}:voice", message.id));
        let playing = self.voice_playing.as_deref() == Some(message.id.as_str());
        let highlighted = self.groups.highlight_message.as_deref() == Some(message.id.as_str());
        let can_quote = message
            .server_id
            .as_deref()
            .is_some_and(|server| !server.trim().is_empty())
            && message.recall.is_none();
        let quote = message.quote.as_ref().and_then(|quote| {
            let text = quote.embedded_text.as_deref().unwrap_or("").trim();
            if text.is_empty() && quote.sender_name.is_none() {
                None
            } else {
                Some((
                    quote
                        .sender_name
                        .clone()
                        .unwrap_or_else(|| "message".into()),
                    text.to_owned(),
                ))
            }
        });
        let time = support_ui::format_clock(message.created_at.as_deref());
        let bar_width = voice_bar_width(message.voice_duration_ms, compact);
        let text_max_width = if compact { 360.0 } else { 540.0 };
        let card_min_width = if compact {
            0.0
        } else {
            bar_width.min(text_max_width)
        };
        let bar_text = theme::bubble_text(outgoing);
        let bar_label = format_voice_duration(message.voice_duration_ms);
        let card_text_size = (theme::bubble_font_size() + 0.5).clamp(14.0, 18.0);
        let transcript_text = message
            .transcript
            .as_ref()
            .filter(|transcript| transcript.status == "done" && !transcript.text.trim().is_empty())
            .map(|transcript| transcript.text.trim().to_owned());
        let transcript_done = transcript_text.is_some();
        let transcript_collapsed =
            transcript_done && self.collapsed_transcripts.contains(&message.id);
        let transcript_failed = message
            .transcript
            .as_ref()
            .is_some_and(|transcript| transcript.status == "failed");
        let has_translation = message
            .translation
            .as_ref()
            .is_some_and(|translation| !translation.text.trim().is_empty());
        let target = self.ui_settings.translate_target.as_str();
        let target_label = i18n::t(ui_settings::translation_language_label(target));
        let can_translate_now = message_can_translate(message)
            && !message.translation.as_ref().is_some_and(|translation| {
                translation.to == target && !translation.text.trim().is_empty()
            });
        let transcribing = result_state.transcribing;
        let translating = result_state.translating;
        let clearing_translation = result_state.clearing_translation;
        let can_recall = message_can_recall(message, outgoing);
        let voice_menu_context = MessageMenuContext {
            view: cx.entity().downgrade(),
            message: message.clone(),
            copy_text: transcript_text.clone(),
            text: transcript_text.clone(),
            target_label,
            can_translate_now,
            translating,
            has_translation,
            clearing_translation,
            can_quote,
            can_recall,
            recalling: result_state.recalling,
        };

        let mut column = v_flex()
            .max_w(px(text_max_width))
            .min_w(px(0.))
            .gap(px(7.))
            .when(outgoing, |this| this.items_end())
            .when(!outgoing, |this| this.items_start());

        if let Some((sender_name, text)) = quote {
            column = column.child(
                div()
                    .max_w(px(text_max_width))
                    .px(px(12.))
                    .py(px(9.))
                    .rounded(px(11.))
                    .border_1()
                    .border_color(theme::voice_card_border())
                    .bg(theme::voice_card())
                    .text_size(px(12.))
                    .line_height(relative(1.45))
                    .child(
                        h_flex()
                            .gap(px(8.))
                            .items_start()
                            .child(
                                div()
                                    .w(px(2.))
                                    .h(px(28.))
                                    .rounded_full()
                                    .bg(theme::accent()),
                            )
                            .child(
                                v_flex()
                                    .min_w(px(0.))
                                    .gap(px(1.))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(11.))
                                            .text_color(theme::voice_card_muted())
                                            .child(sender_name),
                                    )
                                    .child(div().text_color(theme::voice_card_text()).child(text)),
                            ),
                    ),
            );
        }

        let play_id = message.id.clone();
        let bar_menu_context = voice_menu_context.clone();
        let bar = div()
            .id(SharedString::from(format!("{key}-voice")))
            .h(px(50.))
            .w(px(bar_width))
            .px(px(16.))
            .flex()
            .items_center()
            .gap(px(10.))
            .rounded(px(13.))
            .when(outgoing, |this| {
                this.rounded_br(px(5.))
                    .when(grouped, |this| this.rounded_br(px(13.)))
            })
            .when(!outgoing, |this| {
                this.rounded_bl(px(5.))
                    .when(grouped, |this| this.rounded_bl(px(13.)))
            })
            .when(highlighted, |this| {
                this.border_1().border_color(theme::accent())
            })
            .when(!highlighted, |this| {
                this.border_1()
                    .border_color(theme::voice_bar_border(outgoing))
            })
            .bg(theme::voice_bar(outgoing))
            .cursor_pointer()
            .hover(move |style| style.bg(theme::voice_bar_hover(outgoing)))
            .child(if loading_audio {
                Spinner::new().small().color(bar_text).into_any_element()
            } else {
                Icon::new(if playing {
                    IconName::CirclePause
                } else {
                    IconName::Volume2
                })
                .size(px(20.))
                .text_color(bar_text)
                .into_any_element()
            })
            .child(
                div()
                    .text_size(px(14.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(bar_text)
                    .child(bar_label),
            )
            .on_click(cx.listener(move |this, _, _, cx| this.play_voice(play_id.clone(), cx)))
            .context_menu(move |menu, _window, _cx| {
                append_voice_message_menu(
                    menu.min_w(px(220.)),
                    &bar_menu_context,
                    transcript_done,
                    transcript_collapsed,
                    transcribing,
                )
            });
        column = column.child(bar);

        if let Some(transcript) = transcript_text.as_ref() {
            if transcript_collapsed {
                let expand_id = message.id.clone();
                let expand_menu_context = voice_menu_context.clone();
                column = column.child(
                    h_flex()
                        .id(SharedString::from(format!("{key}-expand-transcript")))
                        .items_center()
                        .gap(px(6.))
                        .px(px(10.))
                        .py(px(6.))
                        .rounded(px(10.))
                        .border_1()
                        .border_color(theme::voice_card_border())
                        .bg(theme::voice_card())
                        .cursor_pointer()
                        .hover(|style| style.bg(theme::panel_hover()))
                        .child(
                            Icon::new(IconName::ChevronDown)
                                .size(px(14.))
                                .text_color(theme::voice_card_muted()),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(theme::voice_card_muted())
                                .child(i18n::t("Expand text")),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.toggle_transcript_collapsed(&expand_id, cx);
                        }))
                        .context_menu(move |menu, _window, _cx| {
                            append_voice_message_menu(
                                menu.min_w(px(220.)),
                                &expand_menu_context,
                                true,
                                true,
                                false,
                            )
                        }),
                );
            } else {
                let transcript_menu_context = voice_menu_context.clone();
                column = column.child(
                    div()
                        .id(SharedString::from(format!("{key}-transcript")))
                        .max_w(px(text_max_width))
                        .when(card_min_width > 0., |this| this.min_w(px(card_min_width)))
                        .rounded(px(12.))
                        .border_1()
                        .border_color(theme::voice_card_border())
                        .bg(theme::voice_card())
                        .px(px(14.))
                        .py(px(11.))
                        .text_size(px(card_text_size))
                        .line_height(relative(1.6))
                        .text_color(theme::voice_card_text())
                        .child(transcript.clone())
                        .context_menu(move |menu, _window, _cx| {
                            append_voice_message_menu(
                                menu.min_w(px(220.)),
                                &transcript_menu_context,
                                true,
                                false,
                                false,
                            )
                        }),
                );
            }
        }

        if transcribing && !transcript_done {
            column = column.child(
                h_flex()
                    .w(px(86.))
                    .h(px(52.))
                    .rounded(px(12.))
                    .border_1()
                    .border_color(theme::voice_card_border())
                    .bg(theme::voice_card())
                    .items_center()
                    .justify_center()
                    .child(Spinner::new().large().color(theme::voice_card_muted())),
            );
        }

        if transcript_failed
            && !transcript_done
            && !transcribing
            && result_state.transcript_error.is_none()
        {
            let retry_id = message.id.clone();
            column = column.child(
                h_flex()
                    .px(px(12.))
                    .py(px(8.))
                    .gap(px(8.))
                    .rounded(px(11.))
                    .border_1()
                    .border_color(theme::voice_card_border())
                    .bg(theme::voice_card())
                    .child(
                        Icon::new(IconName::AudioLinesOff)
                            .size(px(15.))
                            .text_color(theme::voice_card_muted()),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(theme::voice_card_muted())
                            .child(i18n::t("No speech recognized")),
                    )
                    .child(
                        Button::new(SharedString::from(format!("{key}-retry-transcribe")))
                            .label(i18n::t("Retry"))
                            .ghost()
                            .xsmall()
                            .rounded(px(8.))
                            .text_color(theme::accent())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.transcribe_voice_message(retry_id.clone(), cx)
                            })),
                    ),
            );
        }

        if let Some(translation) = self.render_translation_card(message, key, text_max_width) {
            column = column.child(translation);
        }

        if let Some(error) = result_state.transcript_error.as_ref() {
            let retry_id = message.id.clone();
            column = column.child(
                v_flex()
                    .max_w(px(text_max_width))
                    .when(card_min_width > 0., |this| {
                        this.min_w(px(card_min_width.min(260.)))
                    })
                    .gap(px(6.))
                    .px(px(12.))
                    .py(px(9.))
                    .rounded(px(11.))
                    .border_1()
                    .border_color(theme::voice_card_border())
                    .bg(theme::voice_card())
                    .child(
                        div()
                            .text_size(px(12.))
                            .line_height(relative(1.4))
                            .text_color(theme::voice_card_danger())
                            .child(error.clone()),
                    )
                    .when(!transcript_done, |this| {
                        this.child(
                            Button::new(SharedString::from(format!("{key}-retry-transcribe")))
                                .label(i18n::t("Retry"))
                                .icon(IconName::RefreshCw)
                                .ghost()
                                .xsmall()
                                .rounded(px(8.))
                                .text_color(theme::accent())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.transcribe_voice_message(retry_id.clone(), cx)
                                })),
                        )
                    }),
            );
        }

        column = column.child(
            h_flex()
                .items_center()
                .gap(px(6.))
                .text_size(px(10.5))
                .text_color(theme::muted_soft())
                .child(time),
        );

        column.into_any_element()
    }

    /// Standalone translation card below the original bubble or voice bar.
    /// It carries only the translated text and WeChat's attribution; clearing
    /// stays in the message context menu, matching the native client layout.
    fn render_translation_card(
        &self,
        message: &wechat_hub_client::Message,
        key: &str,
        max_width: f32,
    ) -> Option<AnyElement> {
        if message.recall.is_some() {
            return None;
        }
        let result_state = self
            .message_result_states
            .get(&message.id)
            .cloned()
            .unwrap_or_default();
        if result_state.translating {
            let target_label = i18n::t(ui_settings::translation_language_label(
                self.ui_settings.translate_target.as_str(),
            ));
            return Some(
                h_flex()
                    .id(SharedString::from(format!("{key}-translation")))
                    .max_w(px(max_width))
                    .h(px(44.))
                    .px(px(14.))
                    .gap(px(8.))
                    .rounded(px(12.))
                    .border_1()
                    .border_color(theme::voice_card_border())
                    .bg(theme::voice_card())
                    .child(Spinner::new().small().color(theme::voice_card_muted()))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(theme::voice_card_muted())
                            .child(trf!("Translating to {}…", target_label)),
                    )
                    .into_any_element(),
            );
        }
        if let Some(translation) = message
            .translation
            .as_ref()
            .filter(|translation| !translation.text.trim().is_empty())
        {
            let card_text_size = (theme::bubble_font_size() + 0.5).clamp(14.0, 18.0);
            return Some(
                v_flex()
                    .id(SharedString::from(format!("{key}-translation")))
                    .max_w(px(max_width))
                    .gap(px(7.))
                    .rounded(px(12.))
                    .border_1()
                    .border_color(theme::voice_card_border())
                    .bg(theme::voice_card())
                    .px(px(14.))
                    .py(px(11.))
                    .child(
                        div()
                            .text_size(px(card_text_size))
                            .line_height(relative(1.6))
                            .text_color(theme::voice_card_text())
                            .child(translation.text.clone()),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                Icon::new(IconName::CircleCheck)
                                    .size(px(14.))
                                    .text_color(theme::voice_card_muted()),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(theme::voice_card_muted())
                                    .child(i18n::t("Translation provided by WeChat")),
                            ),
                    )
                    .into_any_element(),
            );
        }
        if let Some(error) = result_state.translation_error.as_ref() {
            return Some(
                div()
                    .id(SharedString::from(format!("{key}-translation-error")))
                    .max_w(px(max_width))
                    .px(px(14.))
                    .py(px(10.))
                    .rounded(px(12.))
                    .border_1()
                    .border_color(theme::voice_card_border())
                    .bg(theme::voice_card())
                    .text_size(px(12.5))
                    .line_height(relative(1.4))
                    .text_color(theme::voice_card_danger())
                    .child(error.clone())
                    .into_any_element(),
            );
        }
        None
    }

    fn copy_message_text(&mut self, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.status(i18n::t("Copied"), cx);
    }

    fn enlarge_message(
        &mut self,
        message: &wechat_hub_client::Message,
        text: String,
        cx: &mut Context<Self>,
    ) {
        let text = text.trim().to_owned();
        if text.is_empty() {
            return;
        }
        let outgoing = message.direction.as_deref() == Some("outgoing");
        let sender = if outgoing {
            i18n::t("You")
        } else {
            self.state
                .threads
                .iter()
                .find(|thread| thread.id == message.thread_id && thread.kind != "group")
                .and_then(|thread| thread.display_name.clone())
                .or_else(|| message.sender_id.clone())
                .filter(|name| !name.trim().is_empty())
                .unwrap_or_else(|| i18n::t("Them"))
        };
        let translation = message
            .translation
            .as_ref()
            .map(|translation| translation.text.trim().to_owned())
            .filter(|text| !text.is_empty());
        self.enlarged_message = Some(EnlargedMessage {
            sender,
            time: support_ui::format_clock(message.created_at.as_deref()),
            outgoing,
            text,
            translation,
        });
        cx.notify();
    }

    fn toggle_transcript_collapsed(&mut self, message_id: &str, cx: &mut Context<Self>) {
        if !self.collapsed_transcripts.remove(message_id) {
            self.collapsed_transcripts.insert(message_id.to_owned());
        }
        cx.notify();
    }

    fn search_message_text(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let query = search_query_from_text(&text);
        if query.is_empty() {
            return;
        }
        self.open_global_search(cx);
        self.search.input_reset = false;
        self.global_search_input
            .update(cx, |state, cx| state.set_value(query, window, cx));
        let focus = self.global_search_input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        self.run_global_search(cx);
    }

    fn ask_ai_about_text(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let inline = collapse_inline_text(&text);
        if inline.is_empty() {
            return;
        }
        let prompt = trf!("Help me understand this message: {}", inline);
        self.set_active_view(RailView::Ai, cx);
        self.ai_draft
            .update(cx, |state, cx| state.set_value(prompt, window, cx));
        self.ai_error = None;
        let focus = self.ai_draft.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    fn recall_message(&mut self, message_id: String, server_id: String, cx: &mut Context<Self>) {
        if self
            .message_result_states
            .get(&message_id)
            .is_some_and(|state| state.recalling)
        {
            return;
        }
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            self.status(i18n::t("Select an account before recalling a message"), cx);
            return;
        };
        if !self.state.is_signed_in() {
            self.status(i18n::t("Sign in before recalling a message"), cx);
            return;
        }
        let server_id = server_id.trim().to_owned();
        if server_id.is_empty() {
            self.status(i18n::t("This message cannot be recalled"), cx);
            return;
        }
        self.message_result_states
            .entry(message_id.clone())
            .or_default()
            .recalling = true;
        self.status(i18n::t("Recalling message…"), cx);
        self.trace(serde_json::json!({
            "event": "recall.request",
            "messageId": message_id,
        }));
        let trace_id = message_id.clone();
        let trace_account = account.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let operation = match hub.recall_message(&account, &message_id, &server_id) {
                        Ok(operation) => operation,
                        Err(error) => {
                            return Err(message_action_error_text(
                                &error,
                                "Could not recall this message",
                            ));
                        }
                    };
                    let wait = tasks::wait_operation(
                        &hub,
                        &account,
                        operation,
                        Duration::from_millis(250),
                        Duration::from_secs(15),
                        || false,
                    );
                    if !wait.terminal {
                        return Err(i18n::t(
                            "The recall result is uncertain. Check the chat before trying again.",
                        ));
                    }
                    recall_operation_outcome(&wait.operation)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.state.account.as_deref() != Some(trace_account.as_str()) {
                    return;
                }
                if let Some(state) = this.message_result_states.get_mut(&trace_id) {
                    state.recalling = false;
                }
                match result {
                    Ok(()) => {
                        if let Some(message) = this
                            .state
                            .messages
                            .iter_mut()
                            .find(|message| message.id == trace_id)
                        {
                            message.recall = Some(wechat_hub_client::RecallInfo {
                                replacement_text: Some(i18n::t("[Message recalled]")),
                                ..Default::default()
                            });
                        }
                        this.trace(serde_json::json!({
                            "event": "recall.result",
                            "messageId": trace_id,
                        }));
                        this.status(i18n::t("Message recalled"), cx);
                        this.refresh(cx);
                    }
                    Err(message) => {
                        this.trace(serde_json::json!({
                            "event": "recall.error",
                            "messageId": trace_id,
                            "error": message,
                        }));
                        this.status(message, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn render_enlarged_message_dialog(
        &self,
        message: EnlargedMessage,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let text_size = (theme::bubble_font_size() + 4.0).clamp(18.0, 24.0);
        let copy_text = message.text.clone();
        let card = v_flex()
            .id("enlarged-message-dialog")
            .occlude()
            .w(px(620.))
            .max_h(px(640.))
            .rounded(px(20.))
            .border_1()
            .border_color(theme::border_strong())
            .bg(theme::panel_elevated())
            .shadow_lg()
            .overflow_hidden()
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(
                h_flex()
                    .items_center()
                    .gap(px(12.))
                    .px(px(20.))
                    .pt(px(16.))
                    .pb(px(14.))
                    .border_b_1()
                    .border_color(theme::border())
                    .child(
                        div()
                            .size(px(38.))
                            .rounded(px(12.))
                            .bg(if message.outgoing {
                                theme::accent_soft()
                            } else {
                                theme::panel_soft()
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(Icon::new(IconName::Maximize2).size(px(18.)).text_color(
                                if message.outgoing {
                                    theme::accent()
                                } else {
                                    theme::text_soft()
                                },
                            )),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w(px(0.))
                            .gap(px(2.))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(15.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme::text())
                                    .child(message.sender.clone()),
                            )
                            .child(div().text_size(px(11.5)).text_color(theme::muted()).child(
                                if message.time.is_empty() {
                                    i18n::t("Message")
                                } else {
                                    message.time.clone()
                                },
                            )),
                    )
                    .child(
                        Button::new("enlarged-message-close-top")
                            .icon(IconName::X)
                            .ghost()
                            .size(px(30.))
                            .rounded(px(9.))
                            .tooltip(i18n::t("Close"))
                            .text_color(theme::muted())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.enlarged_message = None;
                                cx.notify();
                            })),
                    ),
            )
            .child(
                v_flex()
                    .id("enlarged-message-content")
                    .flex_1()
                    .min_h(px(0.))
                    .max_h(px(480.))
                    .overflow_y_scrollbar()
                    .px(px(22.))
                    .py(px(18.))
                    .gap(px(14.))
                    .child(
                        div()
                            .text_size(px(text_size))
                            .line_height(relative(1.65))
                            .text_color(theme::text())
                            .child(message.text.clone()),
                    )
                    .when_some(message.translation.clone(), |this, translation| {
                        this.child(
                            v_flex()
                                .gap(px(7.))
                                .pt(px(14.))
                                .border_t_1()
                                .border_color(theme::border())
                                .child(
                                    h_flex()
                                        .items_center()
                                        .gap(px(7.))
                                        .child(
                                            Icon::new(IconName::Languages)
                                                .size(px(14.))
                                                .text_color(theme::accent()),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(11.5))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(theme::accent())
                                                .child(i18n::t("Translation")),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_size(px((text_size - 1.0).max(16.0)))
                                        .line_height(relative(1.6))
                                        .text_color(theme::text_soft())
                                        .child(translation),
                                )
                                .child(
                                    h_flex()
                                        .items_center()
                                        .gap(px(6.))
                                        .child(
                                            Icon::new(IconName::CircleCheck)
                                                .size(px(14.))
                                                .text_color(theme::voice_card_muted()),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(11.5))
                                                .text_color(theme::voice_card_muted())
                                                .child(i18n::t("Translation provided by WeChat")),
                                        ),
                                ),
                        )
                    }),
            )
            .child(
                h_flex()
                    .justify_end()
                    .gap(px(8.))
                    .px(px(20.))
                    .py(px(14.))
                    .border_t_1()
                    .border_color(theme::border())
                    .child(
                        Button::new("enlarged-message-copy")
                            .label(i18n::t("Copy"))
                            .icon(IconName::Copy)
                            .outline()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.copy_message_text(copy_text.clone(), cx);
                            })),
                    )
                    .child(
                        Button::new("enlarged-message-close")
                            .label(i18n::t("Close"))
                            .primary()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.enlarged_message = None;
                                cx.notify();
                            })),
                    ),
            );

        div()
            .id("enlarged-message-backdrop")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme::with_alpha(0x000000, 0.58))
            .on_click(cx.listener(|this, _, _, cx| {
                this.enlarged_message = None;
                cx.notify();
            }))
            .child(card)
    }

    fn render_threads(&mut self, width: f32, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let query = self.thread_list_query.trim().to_lowercase();
        if let Some(account_id) = self.state.account.clone() {
            let targets: HashSet<String> = self
                .state
                .threads
                .iter()
                .filter(|thread| {
                    if query.is_empty() {
                        return true;
                    }
                    let title = search_ui::thread_name(thread).to_lowercase();
                    title.contains(&query)
                        || thread.id.to_lowercase().contains(&query)
                        || thread_preview_text(thread).to_lowercase().contains(&query)
                })
                .filter_map(thread_avatar_username)
                .map(str::to_owned)
                .collect();
            for username in targets {
                self.load_avatar(account_id.clone(), username, cx);
            }
        }
        let threads: Vec<&Thread> = self
            .state
            .threads
            .iter()
            .filter(|thread| {
                if query.is_empty() {
                    return true;
                }
                let title = search_ui::thread_name(thread).to_lowercase();
                title.contains(&query)
                    || thread.id.to_lowercase().contains(&query)
                    || thread_preview_text(thread).to_lowercase().contains(&query)
            })
            .collect();
        let header = h_flex()
            .px(px(12.))
            .pt(px(10.))
            .pb(px(10.))
            .gap(px(8.))
            .items_center()
            .child(
                h_flex()
                    .flex_1()
                    .min_w(px(0.))
                    .h(px(32.))
                    .px(px(8.))
                    .gap(px(5.))
                    .rounded(px(7.))
                    .bg(theme::search_background())
                    .child(
                        div()
                            .id("threads-global-search")
                            .size(px(24.))
                            .rounded(px(5.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(|style| style.bg(theme::rail_hover()))
                            .child(
                                Icon::new(IconName::Search)
                                    .size(px(15.))
                                    .text_color(theme::muted()),
                            )
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_global_search(cx))),
                    )
                    .child(
                        Input::new(&self.thread_list_input)
                            .appearance(false)
                            .bordered(false)
                            .flex_1(),
                    ),
            )
            .child(
                self.icon_button("threads-new-chat", IconName::Plus, i18n::t("New chat"))
                    .size(px(32.))
                    .on_click(
                        cx.listener(|this, _, _, cx| this.set_active_view(RailView::Contacts, cx)),
                    ),
            );

        let list = v_flex()
            .id("thread-list")
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scrollbar()
            .pb(px(8.))
            .when(threads.is_empty(), |this| {
                this.child(
                    v_flex()
                        .items_center()
                        .gap(px(6.))
                        .px(px(22.))
                        .py(px(46.))
                        .child(
                            img(assets::BRAND_LOGO_PNG)
                                .size(px(40.))
                                .object_fit(ObjectFit::Contain),
                        )
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme::text_soft())
                                .child(if query.is_empty() {
                                    i18n::t("No conversations yet")
                                } else {
                                    i18n::t("No matching chats")
                                }),
                        ),
                )
            })
            .children(threads.iter().map(|thread| {
                let id = thread.id.clone();
                let title = search_ui::thread_name(thread);
                let avatar_identity = self.state.account.as_ref().and_then(|account_id| {
                    thread_avatar_username(thread)
                        .map(|username| (account_id.clone(), username.to_owned()))
                });
                let preview_text = thread_preview_text(thread);
                let time = format_list_time(
                    thread
                        .last_message
                        .as_ref()
                        .and_then(|item| item.created_at.as_deref()),
                );
                let unread = thread.unread_count.unwrap_or(0).max(0);
                let muted = thread.muted.unwrap_or(false);
                let selected = self.state.selected_thread.as_deref() == Some(id.as_str());
                let preview = thread_list_preview(preview_text, unread);
                let foreground = if selected {
                    theme::list_selected_foreground()
                } else {
                    theme::text()
                };
                let preview_color = if selected {
                    theme::list_selected_muted()
                } else {
                    theme::muted()
                };
                let meta_color = if selected {
                    theme::list_selected_soft()
                } else {
                    theme::muted_soft()
                };
                let click_id = id.clone();
                div()
                    .id(SharedString::from(format!("thread-{id}")))
                    .w_full()
                    .px(px(12.))
                    .py(px(10.))
                    .gap(px(10.))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .when(selected, |this| this.bg(theme::list_selected()))
                    .when(!selected, |this| {
                        this.hover(|style| style.bg(theme::panel_hover()))
                    })
                    .child(
                        div()
                            .relative()
                            .size(px(LIST_AVATAR_SIZE))
                            .flex_shrink_0()
                            .child(self.render_avatar(
                                avatar_identity.as_ref(),
                                &title,
                                LIST_AVATAR_SIZE,
                                15.,
                            ))
                            .when(unread > 0, |this| {
                                this.child(
                                    div()
                                        .absolute()
                                        .top(px(-3.))
                                        .right(px(-3.))
                                        .size(px(10.))
                                        .rounded_full()
                                        .bg(theme::badge_red()),
                                )
                            })
                            .when(thread.pinned.unwrap_or(false), |this| {
                                this.child(
                                    div()
                                        .absolute()
                                        .right(px(-2.))
                                        .bottom(px(-2.))
                                        .size(px(16.))
                                        .rounded_full()
                                        .bg(if selected {
                                            theme::list_selected_solid()
                                        } else {
                                            theme::panel()
                                        })
                                        .border_1()
                                        .border_color(theme::border_strong())
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(Icon::new(IconName::Pin).size(px(9.)).text_color(
                                            if selected {
                                                foreground
                                            } else {
                                                theme::text_soft()
                                            },
                                        )),
                                )
                            }),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w(px(0.))
                            .gap(px(3.))
                            .child(
                                h_flex()
                                    .gap(px(8.))
                                    .min_w(px(0.))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(px(0.))
                                            .truncate()
                                            .text_size(px(15.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(foreground)
                                            .child(title),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .text_size(px(11.5))
                                            .text_color(meta_color)
                                            .child(time),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .gap(px(8.))
                                    .min_w(px(0.))
                                    .child(
                                        div()
                                            .id(SharedString::from(format!("thread-preview-{id}")))
                                            .flex_1()
                                            .min_w(px(0.))
                                            .truncate()
                                            .text_size(px(13.5))
                                            .text_color(preview_color)
                                            .child(preview),
                                    )
                                    .when(muted, |this| {
                                        this.child(
                                            Icon::new(IconName::BellOff)
                                                .size(px(13.))
                                                .text_color(meta_color),
                                        )
                                    }),
                            ),
                    )
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.select_thread(click_id.clone(), cx)),
                    )
            }));

        v_flex()
            .w(px(width))
            .flex_shrink_0()
            .h_full()
            .min_h(px(0.))
            .bg(theme::panel())
            .child(header)
            .child(list)
    }

    fn load_avatar(&mut self, account_id: String, username: String, cx: &mut Context<Self>) {
        let key = (account_id.clone(), username.clone());
        if self.avatar_images.contains_key(&key)
            || self.avatar_fetching.contains(&key)
            || self.avatar_attempted.contains(&key)
        {
            return;
        }
        let Some(hub) = self.hub.clone() else {
            return;
        };
        self.avatar_fetching.insert(key.clone());
        let trace_key = key.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let bytes = match hub.get_avatar(&account_id, &username)? {
                        Some(bytes) => Some(bytes),
                        None => {
                            let mut operation = hub.refresh_avatar(&account_id, &username)?;
                            for _ in 0..40 {
                                if operation.is_terminal() {
                                    break;
                                }
                                smol::Timer::after(Duration::from_millis(800)).await;
                                operation = hub.get_operation(&account_id, &operation.id)?;
                            }
                            if operation.state == "succeeded" {
                                hub.get_avatar(&account_id, &username)?
                            } else {
                                None
                            }
                        }
                    };
                    bytes
                        .map(|bytes| media_ui::decode_image(&bytes))
                        .transpose()
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.avatar_fetching.remove(&trace_key);
                this.avatar_attempted.insert(trace_key.clone());
                if let Ok(Some(decoded)) = result {
                    this.avatar_images.insert(trace_key.clone(), decoded.image);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn load_own_profile(&mut self, account_id: String, username: String, cx: &mut Context<Self>) {
        let key = (account_id.clone(), username.clone());
        if self.own_profile_fetching.contains(&key) || self.own_profile_attempted.contains(&key) {
            return;
        }
        let Some(hub) = self.hub.clone() else {
            return;
        };
        self.own_profile_fetching.insert(key.clone());
        let trace_key = key.clone();
        cx.spawn(async move |this, cx| {
            let result: anyhow::Result<Option<String>> = cx
                .background_spawn(async move {
                    let nickname = |contact: &wechat_hub_client::Contact| -> Option<String> {
                        contact
                            .nickname
                            .as_deref()
                            .map(str::trim)
                            .filter(|nickname| !nickname.is_empty())
                            .map(str::to_owned)
                    };
                    if let Ok(contact) = hub.get_contact(&account_id, &username)
                        && let Some(nickname) = nickname(&contact)
                    {
                        return Ok(Some(nickname));
                    }
                    let operation = hub.refresh_contact_profile(&account_id, &username)?;
                    let wait = tasks::wait_operation(
                        &hub,
                        &account_id,
                        operation,
                        Duration::from_millis(800),
                        Duration::from_secs(32),
                        || false,
                    );
                    if !wait.terminal || wait.operation.state != "succeeded" {
                        return Ok(None);
                    }
                    Ok(nickname(&hub.get_contact(&account_id, &username)?))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.own_profile_fetching.remove(&trace_key);
                if let Ok(Some(nickname)) = result {
                    this.apply_own_nickname(&trace_key.0, &trace_key.1, nickname);
                }
                this.own_profile_attempted.insert(trace_key);
                cx.notify();
            });
        })
        .detach();
    }

    fn apply_own_nickname(&mut self, account_id: &str, username: &str, nickname: String) {
        let matches = |account: &AccountSummary| {
            account.id == account_id && account_own_username(account) == Some(username)
        };
        for account in &mut self.accounts {
            if matches(account) {
                account.own_nickname = Some(nickname.clone());
            }
        }
        if let Some(account) = self.state.account_summary.as_mut()
            && matches(account)
        {
            account.own_nickname = Some(nickname.clone());
        }
        if let Some(account) = self.settings_account.as_mut()
            && matches(account)
        {
            account.own_nickname = Some(nickname);
        }
    }

    fn render_avatar(
        &self,
        identity: Option<&(String, String)>,
        name: &str,
        size: f32,
        text_size: f32,
    ) -> AnyElement {
        let avatar = div()
            .size(px(size))
            .flex_shrink_0()
            .rounded(px(avatar_radius(size)))
            .overflow_hidden();
        if let Some(image) = identity
            .and_then(|key| self.avatar_images.get(key))
            .cloned()
        {
            avatar
                .child(
                    img(image)
                        .size(px(size))
                        .object_fit(ObjectFit::Cover)
                        .rounded(px(avatar_radius(size))),
                )
                .into_any_element()
        } else {
            avatar
                .bg(theme::avatar_gradient(name))
                .flex()
                .items_center()
                .justify_center()
                .text_color(theme::white())
                .text_size(px(text_size))
                .font_weight(FontWeight::SEMIBOLD)
                .child(initials_of(name))
                .into_any_element()
        }
    }

    fn render_message_avatar(
        &self,
        element_id: SharedString,
        identity: Option<&(String, String)>,
        name: &str,
        compact: bool,
        profile_id: Option<String>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let size = if compact { 40.0 } else { 52.0 };
        let text_size = if compact { 14.0 } else { 18.0 };
        let mut avatar = div()
            .id(element_id)
            .size(px(size))
            .flex_shrink_0()
            .rounded(px(avatar_radius(size)))
            .child(self.render_avatar(identity, name, size, text_size));
        if let Some(profile_id) = profile_id {
            avatar = avatar
                .cursor_pointer()
                .hover(|style| style.opacity(0.82))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.open_contact_side_panel(&profile_id, cx);
                }));
        }
        avatar.into_any_element()
    }

    fn render_messages(
        &mut self,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        if self.state.is_signed_in() && self.active_thread().is_none() {
            return div()
                .id("message-list")
                .flex_1()
                .min_h(px(0.))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .overflow_y_scrollbar()
                .child(
                    Icon::new(IconName::MessagesSquare)
                        .size(px(86.))
                        .text_color(theme::empty_watermark()),
                );
        }
        if self.state.messages.is_empty() {
            return div()
                .id("message-list")
                .flex_1()
                .min_h(px(0.))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(8.))
                .px(px(if compact { 16.0 } else { 24.0 }))
                .py(px(24.))
                .overflow_y_scrollbar()
                .text_size(px(13.))
                .text_color(theme::muted())
                .child(
                    Icon::new(IconName::MessageCircle)
                        .size(px(28.))
                        .text_color(theme::muted_soft()),
                )
                .child(if self.state.is_signed_in() {
                    i18n::t("No messages in this conversation yet")
                } else {
                    i18n::t("Sign in to view conversations")
                });
        }
        let mut list = v_flex()
            .id("message-list")
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scrollbar()
            .px(px(if compact { 12.0 } else { 20.0 }))
            .py(px(14.))
            .gap(px(3.));
        let active_thread = self.active_thread().cloned();
        let account_id = self.state.account.clone();
        let own_username = self
            .state
            .account_summary
            .as_ref()
            .and_then(|account| account.own_username.as_deref())
            .map(str::trim)
            .filter(|username| !username.is_empty())
            .map(str::to_owned);
        let thread_is_group = active_thread
            .as_ref()
            .is_some_and(|thread| thread.kind == "group");
        let direct_profile_id = active_thread
            .as_ref()
            .filter(|thread| thread_supports_contact_profile(thread))
            .map(thread_profile_id);
        let saved_contact_peers: HashSet<String> = self
            .contacts
            .contacts
            .iter()
            .map(contacts_ui::contact_peer)
            .collect();
        if let Some(account_id) = account_id.as_deref() {
            let mut avatar_targets = HashSet::new();
            for message in &self.state.messages {
                if message.kind == 10000
                    || (message.sender_id.is_none() && message.direction.is_none())
                {
                    continue;
                }
                let username = if message.direction.as_deref() == Some("outgoing") {
                    own_username.as_deref()
                } else if thread_is_group {
                    message.sender_id.as_deref()
                } else {
                    active_thread
                        .as_ref()
                        .and_then(|thread| thread.peer_id.as_deref())
                        .or(message.sender_id.as_deref())
                };
                if let Some(username) = username
                    .map(str::trim)
                    .filter(|username| !username.is_empty())
                {
                    avatar_targets.insert((account_id.to_owned(), username.to_owned()));
                }
            }
            for (account_id, username) in avatar_targets {
                self.load_avatar(account_id, username, cx);
            }
        }
        let bubble_max_width = if compact { 440.0 } else { 620.0 };
        let mut previous_sender: Option<(bool, String)> = None;
        for (index, message) in self.state.messages.iter().enumerate() {
            let key = format!("message-{}-{index}", message.id);
            let outgoing = message.direction.as_deref() == Some("outgoing");
            let sender = if outgoing {
                i18n::t("You")
            } else {
                message
                    .sender_id
                    .clone()
                    .filter(|sender| !sender.is_empty())
                    .unwrap_or_else(|| i18n::t("Them"))
            };
            let grouped = previous_sender
                .as_ref()
                .is_some_and(|(prev_out, prev_sender)| {
                    *prev_out == outgoing && *prev_sender == sender
                });
            previous_sender = Some((outgoing, sender.clone()));
            let show_avatar = message.kind != 10000
                && (outgoing || message.sender_id.is_some() || message.direction.is_some());
            let avatar_username = if outgoing {
                own_username.clone()
            } else if thread_is_group {
                message.sender_id.clone()
            } else {
                active_thread
                    .as_ref()
                    .and_then(|thread| thread.peer_id.clone())
                    .or_else(|| message.sender_id.clone())
            };
            let avatar_identity = account_id
                .as_ref()
                .zip(avatar_username.as_ref())
                .map(|(account_id, username)| (account_id.clone(), username.clone()));
            let avatar_name = if outgoing {
                own_username.clone().unwrap_or_else(|| i18n::t("You"))
            } else if thread_is_group {
                message
                    .sender_id
                    .as_deref()
                    .and_then(|sender_id| {
                        active_thread
                            .as_ref()?
                            .avatar_members
                            .as_deref()?
                            .iter()
                            .find(|member| member.id == sender_id)
                            .map(|member| member.display_name.trim().to_owned())
                    })
                    .filter(|name| !name.is_empty())
                    .or_else(|| message.sender_id.clone())
                    .unwrap_or_else(|| i18n::t("Them"))
            } else {
                active_thread
                    .as_ref()
                    .and_then(|thread| thread.display_name.clone())
                    .or_else(|| avatar_username.clone())
                    .unwrap_or_else(|| i18n::t("Them"))
            };
            let avatar_profile_id = if outgoing {
                None
            } else if thread_is_group {
                avatar_username
                    .as_ref()
                    .filter(|username| saved_contact_peers.contains(*username))
                    .cloned()
            } else {
                direct_profile_id.clone()
            };

            if message.kind == 34 && message.recall.is_none() {
                let voice =
                    self.render_voice_message(message, &key, outgoing, grouped, compact, cx);
                let mut children = Vec::with_capacity(2);
                if show_avatar {
                    let avatar = self.render_message_avatar(
                        SharedString::from(format!("{key}-avatar")),
                        avatar_identity.as_ref(),
                        &avatar_name,
                        compact,
                        avatar_profile_id.clone(),
                        cx,
                    );
                    if outgoing {
                        children.push(voice);
                        children.push(avatar);
                    } else {
                        children.push(avatar);
                        children.push(voice);
                    }
                } else {
                    children.push(voice);
                }
                list = list.child(
                    div()
                        .id(SharedString::from(key.clone()))
                        .w_full()
                        .flex()
                        .items_start()
                        .gap(px(if compact { 10.0 } else { 14.0 }))
                        .when(outgoing, |this| this.justify_end())
                        .when(!grouped, |this| this.pt(px(6.)))
                        .children(children),
                );
                continue;
            }

            let media_kind = MediaViewKind::for_message(message);
            let body = if let Some(recall) = &message.recall {
                recall
                    .replacement_text
                    .clone()
                    .or_else(|| message.body.clone())
                    .unwrap_or_else(|| i18n::t("[Message recalled]"))
            } else if media_kind.is_some() {
                message
                    .body
                    .clone()
                    .filter(|text| {
                        let trimmed = text.trim();
                        !trimmed.is_empty() && !trimmed.starts_with('<')
                    })
                    .unwrap_or_default()
            } else {
                message
                    .body
                    .clone()
                    .filter(|text| !text.is_empty())
                    .unwrap_or_else(|| trf!("[Message type {}]", message.kind))
            };
            let quote = message.quote.as_ref().and_then(|quote| {
                let text = quote.embedded_text.as_deref().unwrap_or("").trim();
                if text.is_empty() && quote.sender_name.is_none() {
                    None
                } else {
                    Some((
                        quote
                            .sender_name
                            .clone()
                            .unwrap_or_else(|| "message".into()),
                        text.to_owned(),
                    ))
                }
            });
            let can_quote = message
                .server_id
                .as_deref()
                .is_some_and(|server| !server.trim().is_empty())
                && message.recall.is_none();
            let highlighted = self.groups.highlight_message.as_deref() == Some(message.id.as_str());
            let time = support_ui::format_clock(message.created_at.as_deref());
            let meta_color = theme::bubble_meta(outgoing);
            let result_state = self
                .message_result_states
                .get(&message.id)
                .cloned()
                .unwrap_or_default();
            let target = self.ui_settings.translate_target.as_str();
            let target_label = i18n::t(ui_settings::translation_language_label(target));
            let translating = result_state.translating;
            let clearing_translation = result_state.clearing_translation;
            let has_translation = message
                .translation
                .as_ref()
                .is_some_and(|translation| !translation.text.trim().is_empty());
            let can_translate_now = message_can_translate(message)
                && !message.translation.as_ref().is_some_and(|translation| {
                    translation.to == target && !translation.text.trim().is_empty()
                });
            let menu_text = message
                .body
                .as_deref()
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .filter(|text| media_kind.is_none() || !text.starts_with('<'))
                .map(str::to_owned);
            let copy_text = menu_text.clone();
            let can_recall = message_can_recall(message, outgoing);
            let recalling = result_state.recalling;
            let has_actions = message.recall.is_none()
                && (copy_text.is_some()
                    || can_translate_now
                    || translating
                    || has_translation
                    || clearing_translation
                    || can_quote
                    || can_recall
                    || recalling);
            let menu_context = MessageMenuContext {
                view: cx.entity().downgrade(),
                message: message.clone(),
                copy_text,
                text: menu_text,
                target_label,
                can_translate_now,
                translating,
                has_translation,
                clearing_translation,
                can_quote,
                can_recall,
                recalling,
            };

            let mut bubble = div()
                .id(SharedString::from(format!("{key}-bubble")))
                .max_w(px(bubble_max_width))
                .px(px(16.))
                .pt(px(9.))
                .pb(px(6.))
                .flex()
                .flex_col()
                .gap(px(3.))
                .text_size(px(theme::bubble_font_size()))
                .line_height(relative(1.4))
                .when(outgoing, |this| {
                    this.bg(theme::bubble_out())
                        .text_color(theme::bubble_text(true))
                        .rounded(px(12.))
                        .rounded_br(px(6.))
                        .when(grouped, |this| this.rounded_br(px(12.)))
                })
                .when(!outgoing, |this| {
                    this.bg(theme::bubble_in())
                        .text_color(theme::bubble_text(false))
                        .rounded(px(12.))
                        .rounded_bl(px(6.))
                        .when(grouped, |this| this.rounded_bl(px(12.)))
                })
                .when(highlighted, |this| {
                    this.border_1().border_color(theme::accent())
                })
                .when(message.recall.is_some(), |this| {
                    this.text_color(theme::muted())
                });

            if let Some((sender_name, text)) = quote {
                bubble = bubble.child(
                    div()
                        .id(SharedString::from(format!("{key}-quote")))
                        .px(px(8.))
                        .py(px(5.))
                        .mb(px(2.))
                        .rounded(px(9.))
                        .bg(theme::bubble_surface(outgoing))
                        .text_size(px(11.5))
                        .line_height(relative(1.45))
                        .child(
                            h_flex()
                                .gap(px(7.))
                                .items_start()
                                .child(div().w(px(2.)).h(px(28.)).rounded_full().bg(meta_color))
                                .child(
                                    v_flex()
                                        .min_w(px(0.))
                                        .gap(px(1.))
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(11.))
                                                .text_color(meta_color)
                                                .child(sender_name),
                                        )
                                        .child(div().text_color(meta_color).child(text)),
                                ),
                        ),
                );
            }
            if let Some(media_kind) = media_kind {
                bubble = bubble.child(self.render_media_block(message, media_kind, cx));
            }
            if !body.is_empty() {
                bubble = bubble.child(div().child(body));
            }
            bubble = bubble.child(
                h_flex()
                    .id(SharedString::from(format!("{key}-meta")))
                    .justify_end()
                    .gap(px(6.))
                    .text_size(px(10.))
                    .text_color(meta_color)
                    .child(time),
            );
            let bubble: AnyElement = if has_actions {
                bubble
                    .context_menu(move |menu, _window, _cx| {
                        append_message_menu(menu.min_w(px(220.)), &menu_context, false)
                    })
                    .into_any_element()
            } else {
                bubble.into_any_element()
            };
            let mut message_column = v_flex()
                .max_w(px(bubble_max_width))
                .min_w(px(0.))
                .gap(px(7.))
                .when(outgoing, |this| this.items_end())
                .when(!outgoing, |this| this.items_start())
                .child(bubble);
            if let Some(translation) = self.render_translation_card(message, &key, bubble_max_width)
            {
                message_column = message_column.child(translation);
            }
            let message_column = message_column.into_any_element();
            let mut children = Vec::with_capacity(2);
            if show_avatar {
                let avatar = self.render_message_avatar(
                    SharedString::from(format!("{key}-avatar")),
                    avatar_identity.as_ref(),
                    &avatar_name,
                    compact,
                    avatar_profile_id,
                    cx,
                );
                if outgoing {
                    children.push(message_column);
                    children.push(avatar);
                } else {
                    children.push(avatar);
                    children.push(message_column);
                }
            } else {
                children.push(message_column);
            }
            list = list.child(
                div()
                    .id(SharedString::from(key.clone()))
                    .w_full()
                    .flex()
                    .items_start()
                    .gap(px(if compact { 10.0 } else { 14.0 }))
                    .when(outgoing, |this| this.justify_end())
                    .when(!grouped, |this| this.pt(px(6.)))
                    .children(children),
            );
        }
        list
    }
}

impl Render for ChatView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_pending_inputs(window, cx);
        self.sync_pending_contact_inputs(window, cx);
        self.sync_pending_group_inputs(window, cx);
        self.sync_pending_search_inputs(window, cx);
        self.sync_pending_support_inputs(window, cx);
        let viewport_width = f32::from(window.viewport_size().width);
        let workspace_width = (viewport_width - RAIL_WIDTH - ACCOUNT_STRIP_WIDTH).max(0.0);

        let account_strip = self.render_account_strip(cx).into_any_element();
        let add_account_dialog = self
            .add_account_open
            .then(|| self.render_add_account_dialog(cx).into_any_element());
        let remove_account_dialog = self
            .remove_account_target
            .is_some()
            .then(|| self.render_remove_account_dialog(cx).into_any_element());
        let toast = self.render_toast(cx);

        if !self.state.is_signed_in() {
            let screen: AnyElement = if self.active_view == RailView::Settings {
                self.render_settings(window, cx).into_any_element()
            } else if self.active_view == RailView::Accounts {
                self.render_account_manager(viewport_width, cx)
                    .into_any_element()
            } else {
                self.render_login_screen(cx).into_any_element()
            };
            return div()
                .size_full()
                .relative()
                .flex()
                .flex_col()
                .items_stretch()
                .bg(theme::background())
                .text_color(theme::text())
                .text_size(px(14.))
                .child(self.render_window_titlebar())
                .child(
                    h_flex()
                        .w_full()
                        .flex_1()
                        .min_w(px(0.))
                        .min_h(px(0.))
                        .items_stretch()
                        .relative()
                        .child(account_strip)
                        .child(
                            div()
                                .flex_1()
                                .flex()
                                .flex_col()
                                .min_w(px(0.))
                                .min_h(px(0.))
                                .relative()
                                .child(screen),
                        ),
                )
                .when_some(add_account_dialog, |this, dialog| this.child(dialog))
                .when_some(remove_account_dialog, |this, dialog| this.child(dialog))
                .when_some(toast, |this, toast| this.child(toast));
        }

        let rail = self.render_rail(cx);
        let workspace: AnyElement = match self.active_view {
            RailView::Chats => self
                .render_chat_workspace(workspace_width, cx)
                .into_any_element(),
            RailView::Contacts => self.render_contacts(workspace_width, cx).into_any_element(),
            RailView::Requests => self.render_requests(cx).into_any_element(),
            RailView::Ai => self.render_ai(cx).into_any_element(),
            RailView::Support => self.render_support(workspace_width, cx).into_any_element(),
            RailView::Moments => self.render_moments(workspace_width, cx).into_any_element(),
            RailView::Settings => self.render_settings(window, cx).into_any_element(),
            RailView::Accounts => self
                .render_account_manager(viewport_width, cx)
                .into_any_element(),
        };
        let global_search = self
            .search
            .open
            .then(|| self.render_global_search(cx).into_any_element());
        let video = self.render_video();
        let account_menu = self
            .account_menu_open
            .then(|| self.render_account_menu(cx).into_any_element());
        let enlarged_message = self.enlarged_message.clone().map(|message| {
            self.render_enlarged_message_dialog(message, cx)
                .into_any_element()
        });

        div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .items_stretch()
            .bg(theme::background())
            .text_color(theme::text())
            .text_size(px(14.))
            .child(self.render_window_titlebar())
            .child(
                h_flex()
                    .w_full()
                    .flex_1()
                    .min_w(px(0.))
                    .min_h(px(0.))
                    .items_stretch()
                    .child(account_strip)
                    .child(rail)
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .min_h(px(0.))
                            .flex()
                            .flex_col()
                            .child(workspace),
                    ),
            )
            .when_some(video, |this, video| this.child(video))
            .when_some(account_menu, |this, menu| this.child(menu))
            .when_some(add_account_dialog, |this, dialog| this.child(dialog))
            .when_some(remove_account_dialog, |this, dialog| this.child(dialog))
            .when_some(global_search, |this, search| this.child(search))
            .when_some(enlarged_message, |this, dialog| this.child(dialog))
            .when_some(toast, |this, toast| this.child(toast))
    }
}

impl ChatView {
    fn render_window_titlebar(&self) -> impl IntoElement {
        TitleBar::new()
            .window_controls(true)
            .w_full()
            .h(px(TITLEBAR_HEIGHT))
            .flex_shrink_0()
            .border_b_0()
            .bg(theme::titlebar_background())
            .text_color(theme::muted())
    }

    fn rail_icon_button(
        &self,
        id: &'static str,
        view: RailView,
        icon: impl Into<Icon>,
        _label: String,
        badge: Option<String>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let active = self.active_view == view;
        div()
            .id(id)
            .relative()
            .size(px(42.))
            .rounded(px(9.))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .when(!active, |this| {
                this.hover(|style| style.bg(theme::rail_hover()))
            })
            .child(Icon::new(icon).size(px(22.)).text_color(if active {
                theme::rail_selected()
            } else {
                theme::rail_muted()
            }))
            .when_some(badge, |this, badge| {
                this.child(
                    div()
                        .absolute()
                        .top(px(1.))
                        .right(px(1.))
                        .min_w(px(15.))
                        .h(px(15.))
                        .px(px(3.))
                        .rounded_full()
                        .bg(theme::badge_red())
                        .text_size(px(10.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::white())
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(badge),
                )
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.account_menu_open = false;
                this.set_active_view(view, cx)
            }))
            .into_any_element()
    }

    fn render_rail(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let friend_pending = self.requests.pending_count as i64;
        let support_pending = self.support.pending_count() as i64;
        let nav = v_flex()
            .gap(px(6.))
            .child(self.rail_icon_button(
                "rail-chats",
                RailView::Chats,
                IconName::MessageCircle,
                i18n::t("Chats"),
                None,
                cx,
            ))
            .child(self.rail_icon_button(
                "rail-contacts",
                RailView::Contacts,
                IconName::ContactRound,
                i18n::t("Contacts"),
                None,
                cx,
            ))
            .child(self.rail_icon_button(
                "rail-requests",
                RailView::Requests,
                IconName::UserPlus,
                i18n::t("Requests"),
                (friend_pending > 0).then(|| badge_text(friend_pending)),
                cx,
            ))
            .child(self.rail_icon_button(
                "rail-ai",
                RailView::Ai,
                IconName::Sparkles,
                i18n::t("AI"),
                None,
                cx,
            ))
            .child(self.rail_icon_button(
                "rail-support",
                RailView::Support,
                IconName::Headset,
                i18n::t("Support"),
                (support_pending > 0).then(|| badge_text(support_pending)),
                cx,
            ))
            .child(self.rail_icon_button(
                "rail-moments",
                RailView::Moments,
                Icon::default().path(assets::MOMENTS_ICON_SVG),
                i18n::t("Moments"),
                None,
                cx,
            ));

        div()
            .w(px(RAIL_WIDTH))
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .items_center()
            .pt(px(10.))
            .pb(px(10.))
            .border_r_1()
            .border_color(theme::border())
            .bg(theme::rail_background())
            .child(nav)
            .child(div().flex_1())
            .child(self.rail_icon_button(
                "rail-settings",
                RailView::Settings,
                IconName::Settings,
                i18n::t("Settings"),
                None,
                cx,
            ))
    }

    fn render_account_strip(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let profile_targets: Vec<(String, String)> = self
            .accounts
            .iter()
            .filter(|account| account.authenticated)
            .filter_map(|account| {
                account_own_username(account)
                    .map(|username| (account.id.clone(), username.to_owned()))
            })
            .collect();
        for (account_id, username) in profile_targets {
            self.load_avatar(account_id.clone(), username.clone(), cx);
            self.load_own_profile(account_id, username, cx);
        }
        let current_id = self.state.account.clone();
        let mut ordered: Vec<&AccountSummary> = self.accounts.iter().collect();
        ordered.sort_by_key(|account| current_id.as_deref() != Some(account.id.as_str()));
        let entries: Vec<AnyElement> = ordered
            .into_iter()
            .map(|account| {
                let active = current_id.as_deref() == Some(account.id.as_str());
                let display = account_display_name(account);
                let strip_label = display.clone();
                let avatar_identity = account_own_username(account)
                    .map(|username| (account.id.clone(), username.to_owned()));
                let signing_in = active && self.login_busy;
                let tone = account_connection_tone(
                    account.connection.as_deref(),
                    account.authenticated,
                    account.offline_mode,
                    signing_in,
                );
                let account_id = account.id.clone();
                let menu_account_id = account.id.clone();
                v_flex()
                    .id(SharedString::from(format!("account-strip-{}", account.id)))
                    .relative()
                    .w_full()
                    .py(px(6.))
                    .px(px(4.))
                    .gap(px(4.))
                    .items_center()
                    .rounded(px(14.))
                    .cursor_pointer()
                    .when(!active, |this| {
                        this.hover(|style| style.bg(theme::panel_hover()))
                    })
                    .child(
                        div()
                            .relative()
                            .size(px(40.))
                            .flex_shrink_0()
                            .child(self.render_avatar(avatar_identity.as_ref(), &display, 40., 15.))
                            .child(
                                div()
                                    .absolute()
                                    .right(px(-1.))
                                    .bottom(px(-1.))
                                    .size(px(12.))
                                    .rounded_full()
                                    .bg(tone)
                                    .border_2()
                                    .border_color(theme::account_strip_background()),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .truncate()
                            .text_center()
                            .text_size(px(10.5))
                            .line_height(relative(1.2))
                            .when(active, |this| {
                                this.text_color(theme::accent())
                                    .font_weight(FontWeight::SEMIBOLD)
                            })
                            .when(!active, |this| this.text_color(theme::muted()))
                            .child(strip_label),
                    )
                    .when(active, |this| {
                        this.child(
                            div()
                                .absolute()
                                .left(px(0.))
                                .top(px(14.))
                                .w(px(3.))
                                .h(px(24.))
                                .rounded_full()
                                .bg(theme::accent()),
                        )
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.state.account.as_deref() != Some(account_id.as_str()) {
                            this.switch_account(&account_id, cx);
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, _, _, cx| {
                            if this.state.account.as_deref() == Some(menu_account_id.as_str()) {
                                this.account_menu_open = true;
                                cx.notify();
                            }
                        }),
                    )
                    .into_any_element()
            })
            .collect();

        let add = v_flex()
            .id("account-strip-add")
            .w_full()
            .py(px(6.))
            .px(px(4.))
            .items_center()
            .rounded(px(14.))
            .cursor_pointer()
            .hover(|style| style.bg(theme::panel_hover()))
            .child(
                div()
                    .size(px(40.))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        Icon::new(IconName::Plus)
                            .size(px(18.))
                            .text_color(theme::muted()),
                    ),
            )
            .on_click(cx.listener(|this, _, window, cx| this.open_add_account_dialog(window, cx)));

        let manage_active = self.active_view == RailView::Accounts;
        let manage = div()
            .id("account-strip-manage")
            .self_start()
            .ml(px(6.))
            .size(px(42.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(10.))
            .cursor_pointer()
            .hover(|style| style.bg(theme::panel_hover()))
            .child(
                Icon::new(IconName::Menu)
                    .size(px(18.))
                    .text_color(if manage_active {
                        theme::accent()
                    } else {
                        theme::muted()
                    }),
            )
            .on_click(cx.listener(|this, _, _, cx| this.open_account_manager(cx)));

        v_flex()
            .w(px(ACCOUNT_STRIP_WIDTH))
            .h_full()
            .flex_shrink_0()
            .items_center()
            .pt(px(6.))
            .pb(px(10.))
            .border_r_1()
            .border_color(theme::border())
            .bg(theme::account_strip_background())
            .child(
                v_flex()
                    .id("account-strip-list")
                    .flex_1()
                    .min_h(px(0.))
                    .w_full()
                    .items_center()
                    .gap(px(4.))
                    .overflow_y_scrollbar()
                    .children(entries)
                    .child(add),
            )
            .child(manage)
    }

    fn render_add_account_dialog(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let creating = self.account_creating;
        let card = v_flex()
            .id("add-account-dialog")
            .occlude()
            .w(px(430.))
            .rounded(px(18.))
            .border_1()
            .border_color(theme::border_strong())
            .bg(theme::panel_elevated())
            .shadow_lg()
            .overflow_hidden()
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(
                h_flex()
                    .gap(px(12.))
                    .items_center()
                    .px(px(20.))
                    .pt(px(18.))
                    .pb(px(14.))
                    .child(
                        div()
                            .size(px(40.))
                            .rounded(px(12.))
                            .bg(theme::accent_soft())
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                Icon::new(IconName::UserPlus)
                                    .size(px(20.))
                                    .text_color(theme::accent()),
                            ),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w(px(0.))
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(16.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme::text())
                                    .child(i18n::t("Add account")),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .line_height(relative(1.45))
                                    .text_color(theme::muted())
                                    .child(i18n::t(
                                        "Create a new account slot and scan with WeChat to sign in.",
                                    )),
                            ),
                    )
                    .child(
                        Button::new("add-account-close")
                            .icon(IconName::X)
                            .ghost()
                            .size(px(30.))
                            .rounded(px(9.))
                            .tooltip(i18n::t("Close"))
                            .text_color(theme::muted())
                            .disabled(creating)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.add_account_open = false;
                                this.add_account_error = None;
                                cx.notify();
                            })),
                    ),
            )
            .child(
                v_flex()
                    .px(px(20.))
                    .pb(px(18.))
                    .gap(px(10.))
                    .child(
                        v_flex()
                            .gap(px(6.))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme::text_soft())
                                    .child(i18n::t("Account name (optional)")),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .px(px(10.))
                                    .h(px(40.))
                                    .rounded(px(11.))
                                    .border_1()
                                    .border_color(theme::border_strong())
                                    .bg(theme::panel_soft())
                                    .flex()
                                    .items_center()
                                    .child(
                                        Input::new(&self.add_account_alias_input)
                                            .appearance(false)
                                            .bordered(false)
                                            .w_full(),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(theme::muted_soft())
                                    .child(i18n::t(
                                        "Letters, numbers, hyphens and underscores only. Leave blank to use the account ID.",
                                    )),
                            ),
                    )
                    .when_some(self.add_account_error.clone(), |this, error| {
                        this.child(
                            h_flex()
                                .gap(px(7.))
                                .p(px(9.))
                                .rounded(px(10.))
                                .bg(theme::with_alpha(0xf87171, 0.10))
                                .border_1()
                                .border_color(theme::with_alpha(0xf87171, 0.24))
                                .child(
                                    Icon::new(IconName::CircleAlert)
                                        .size(px(14.))
                                        .text_color(theme::danger_text()),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .text_size(px(11.5))
                                        .text_color(theme::danger_text())
                                        .child(error),
                                ),
                        )
                    })
                    .child(
                        h_flex()
                            .pt(px(4.))
                            .gap(px(8.))
                            .justify_end()
                            .child(
                                Button::new("add-account-cancel")
                                    .label(i18n::t("Cancel"))
                                    .outline()
                                    .disabled(creating)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.add_account_open = false;
                                        this.add_account_error = None;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("add-account-submit")
                                    .label(if creating {
                                        i18n::t("Creating…")
                                    } else {
                                        i18n::t("Create account")
                                    })
                                    .icon(IconName::UserPlus)
                                    .primary()
                                    .loading(creating)
                                    .disabled(creating)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.submit_add_account(cx)
                                    })),
                            ),
                    ),
            );

        div()
            .id("add-account-backdrop")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme::with_alpha(0x000000, 0.5))
            .on_click(cx.listener(|this, _, _, cx| {
                if !this.account_creating {
                    this.add_account_open = false;
                    this.add_account_error = None;
                    cx.notify();
                }
            }))
            .child(card)
    }

    fn render_remove_account_dialog(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let removing = self.account_removing;
        let target = self.remove_account_target.as_deref().unwrap_or_default();
        let display = self
            .accounts
            .iter()
            .find(|account| account.id == target)
            .map(account_display_name)
            .unwrap_or_else(|| target.to_owned());
        let card = v_flex()
            .id("remove-account-dialog")
            .occlude()
            .w(px(430.))
            .rounded(px(18.))
            .border_1()
            .border_color(theme::border_strong())
            .bg(theme::panel_elevated())
            .shadow_lg()
            .overflow_hidden()
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(
                h_flex()
                    .gap(px(12.))
                    .items_center()
                    .px(px(20.))
                    .pt(px(18.))
                    .pb(px(14.))
                    .child(
                        div()
                            .size(px(40.))
                            .rounded(px(12.))
                            .bg(theme::with_alpha(0xf87171, 0.12))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                Icon::new(IconName::Trash)
                                    .size(px(19.))
                                    .text_color(theme::danger_text()),
                            ),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w(px(0.))
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(16.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme::text())
                                    .child(i18n::t("Remove account?")),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .line_height(relative(1.45))
                                    .text_color(theme::muted())
                                    .child(trf!(
                                        "This removes {} from this device's account list. Local files stay on disk.",
                                        display
                                    )),
                            ),
                    )
                    .child(
                        Button::new("remove-account-close")
                            .icon(IconName::X)
                            .ghost()
                            .size(px(30.))
                            .rounded(px(9.))
                            .tooltip(i18n::t("Close"))
                            .text_color(theme::muted())
                            .disabled(removing)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.close_remove_account_dialog(cx);
                            })),
                    ),
            )
            .child(
                v_flex()
                    .px(px(20.))
                    .pb(px(18.))
                    .gap(px(10.))
                    .child(
                        h_flex()
                            .gap(px(8.))
                            .p(px(10.))
                            .rounded(px(11.))
                            .border_1()
                            .border_color(theme::accent_alpha(0.18))
                            .bg(theme::accent_faint())
                            .child(
                                Icon::new(IconName::Info)
                                    .size(px(14.))
                                    .text_color(theme::accent()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .text_size(px(11.5))
                                    .line_height(relative(1.5))
                                    .text_color(theme::text_soft())
                                    .child(i18n::t(
                                        "The WeChat account itself is not affected.",
                                    )),
                            ),
                    )
                    .when_some(self.remove_account_error.clone(), |this, error| {
                        this.child(
                            h_flex()
                                .gap(px(7.))
                                .p(px(9.))
                                .rounded(px(10.))
                                .bg(theme::with_alpha(0xf87171, 0.10))
                                .border_1()
                                .border_color(theme::with_alpha(0xf87171, 0.24))
                                .child(
                                    Icon::new(IconName::CircleAlert)
                                        .size(px(14.))
                                        .text_color(theme::danger_text()),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .text_size(px(11.5))
                                        .text_color(theme::danger_text())
                                        .child(error),
                                ),
                        )
                    })
                    .child(
                        h_flex()
                            .pt(px(4.))
                            .gap(px(8.))
                            .justify_end()
                            .child(
                                Button::new("remove-account-cancel")
                                    .label(i18n::t("Cancel"))
                                    .outline()
                                    .disabled(removing)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.close_remove_account_dialog(cx);
                                    })),
                            )
                            .child(
                                Button::new("remove-account-submit")
                                    .label(if removing {
                                        i18n::t("Removing…")
                                    } else {
                                        i18n::t("Remove account")
                                    })
                                    .icon(IconName::Trash)
                                    .danger()
                                    .loading(removing)
                                    .disabled(removing)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.submit_remove_account(cx)
                                    })),
                            ),
                    ),
            );

        div()
            .id("remove-account-backdrop")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme::with_alpha(0x000000, 0.5))
            .on_click(cx.listener(|this, _, _, cx| {
                this.close_remove_account_dialog(cx);
            }))
            .child(card)
    }

    fn render_account_menu(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let account = self.state.account_summary.clone();
        let current_account = self.state.account.clone();
        let label = account
            .as_ref()
            .map(account_display_name)
            .unwrap_or_else(|| i18n::t("Account"));
        let connection = connection_label(
            account
                .as_ref()
                .and_then(|account| account.connection.as_deref()),
            account
                .as_ref()
                .is_some_and(|account| account.authenticated),
        );
        let menu_subtitle = match account.as_ref().and_then(account_own_username) {
            Some(username) => format!("@{username} · {connection}"),
            None => connection.clone(),
        };
        let name_for_avatar = label.clone();
        let avatar_identity = account.as_ref().and_then(|account| {
            account_own_username(account).map(|username| (account.id.clone(), username.to_owned()))
        });
        let other_accounts: Vec<AnyElement> = self
            .accounts
            .iter()
            .filter(|item| Some(item.id.as_str()) != current_account.as_deref())
            .map(|item| {
                let account_id = item.id.clone();
                let display = account_display_name(item);
                let connection = connection_label(item.connection.as_deref(), item.authenticated);
                let avatar_identity = account_own_username(item)
                    .map(|username| (item.id.clone(), username.to_owned()));
                h_flex()
                    .id(SharedString::from(format!("account-switch-{}", item.id)))
                    .w_full()
                    .px(px(8.))
                    .py(px(7.))
                    .gap(px(9.))
                    .rounded(px(8.))
                    .cursor_pointer()
                    .hover(|style| style.bg(theme::panel_hover()))
                    .child(self.render_avatar(avatar_identity.as_ref(), &display, 30., 12.))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w(px(0.))
                            .gap(px(1.))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.5))
                                    .text_color(theme::text())
                                    .child(display),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(10.5))
                                    .text_color(theme::muted())
                                    .child(connection),
                            ),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.switch_account(&account_id, cx);
                    }))
                    .into_any_element()
            })
            .collect();
        div()
            .id("account-menu-backdrop")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .on_click(cx.listener(|this, _, _, cx| {
                this.account_menu_open = false;
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, _, cx| {
                    this.account_menu_open = false;
                    cx.notify();
                }),
            )
            .child(
                div()
                    .id("account-menu")
                    .occlude()
                    .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                    .absolute()
                    .top(px(48.))
                    .left(px(ACCOUNT_STRIP_WIDTH + 2.0))
                    .w(px(276.))
                    .p(px(12.))
                    .rounded(px(12.))
                    .border_1()
                    .border_color(theme::border_strong())
                    .bg(theme::panel_elevated())
                    .shadow_lg()
                    .child(
                        h_flex()
                            .gap(px(10.))
                            .pb(px(12.))
                            .border_b_1()
                            .border_color(theme::border())
                            .child(self.render_avatar(
                                avatar_identity.as_ref(),
                                &name_for_avatar,
                                34.,
                                14.,
                            ))
                            .child(
                                v_flex()
                                    .min_w(px(0.))
                                    .flex_1()
                                    .gap(px(2.))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(13.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(label),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(11.))
                                            .text_color(theme::muted())
                                            .child(menu_subtitle),
                                    ),
                            ),
                    )
                    .when(!other_accounts.is_empty(), |this| {
                        this.child(
                            v_flex()
                                .pt(px(8.))
                                .pb(px(2.))
                                .gap(px(1.))
                                .border_b_1()
                                .border_color(theme::border())
                                .children(other_accounts),
                        )
                    })
                    .child(
                        v_flex()
                            .pt(px(10.))
                            .gap(px(8.))
                            .child(
                                Button::new("account-manage")
                                    .label(i18n::t("Manage accounts"))
                                    .icon(IconName::Users)
                                    .outline()
                                    .w_full()
                                    .justify_center()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.open_account_manager(cx);
                                    })),
                            )
                            .child(
                                Button::new("account-refresh")
                                    .label(if self.account_refreshing {
                                        i18n::t("Refreshing…")
                                    } else {
                                        i18n::t("Refresh account")
                                    })
                                    .icon(IconName::RefreshCw)
                                    .outline()
                                    .w_full()
                                    .justify_center()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.account_menu_open = false;
                                        this.refresh_account_status(cx)
                                    })),
                            )
                            .child(
                                Button::new("account-add-menu")
                                    .label(i18n::t("Add account"))
                                    .icon(IconName::UserPlus)
                                    .outline()
                                    .w_full()
                                    .justify_center()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.account_menu_open = false;
                                        this.open_add_account_dialog(window, cx);
                                    })),
                            )
                            .child(
                                Button::new("account-settings")
                                    .label(i18n::t("Account & connection"))
                                    .icon(IconName::Settings)
                                    .outline()
                                    .w_full()
                                    .justify_center()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.open_account_settings(cx);
                                    })),
                            )
                            .child(
                                Button::new("account-logout")
                                    .label(if self.logging_out {
                                        i18n::t("Logging out…")
                                    } else {
                                        i18n::t("Log out")
                                    })
                                    .icon(IconName::LogOut)
                                    .outline()
                                    .w_full()
                                    .justify_center()
                                    .border_color(theme::with_alpha(0xf87171, 0.22))
                                    .bg(theme::with_alpha(0xf87171, 0.06))
                                    .text_color(theme::danger_text())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.account_menu_open = false;
                                        this.logout_account(cx)
                                    })),
                            ),
                    ),
            )
    }

    fn render_toast(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let message = self.toast.clone()?;
        Some(
            div()
                .absolute()
                .bottom(px(24.))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(
                    div()
                        .id("shell-toast")
                        .occlude()
                        .px(px(14.))
                        .py(px(8.))
                        .rounded(px(12.))
                        .border_1()
                        .border_color(theme::border_strong())
                        .bg(theme::panel_elevated())
                        .text_size(px(12.))
                        .text_color(theme::text_soft())
                        .child(message)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.toast = None;
                            cx.notify();
                        })),
                )
                .into_any_element(),
        )
    }

    fn begin_threads_resize(&mut self, pointer_x: Pixels, width: f32) {
        self.threads_resize_origin = Some(ThreadsResizeOrigin {
            x: pointer_x,
            width,
            changed: false,
        });
    }

    fn drag_threads_width(
        &mut self,
        pointer_x: Pixels,
        min_width: f32,
        max_width: f32,
        cx: &mut Context<Self>,
    ) {
        let Some(origin) = self.threads_resize_origin.as_mut() else {
            return;
        };
        let width = (origin.width + f32::from(pointer_x - origin.x))
            .clamp(min_width, max_width)
            .round();
        if !origin.changed && (width - origin.width).abs() < 0.5 {
            return;
        }
        if self.ui_settings.thread_list_width == Some(width) {
            return;
        }
        self.ui_settings.thread_list_width = Some(width);
        origin.changed = true;
        cx.notify();
    }

    fn finish_threads_resize(&mut self, cx: &mut Context<Self>) {
        let Some(origin) = self.threads_resize_origin.take() else {
            return;
        };
        if origin.changed {
            ui_settings::save(&self.ui_settings);
            cx.notify();
        }
    }

    fn reset_threads_width(&mut self, cx: &mut Context<Self>) {
        self.threads_resize_origin = None;
        if self.ui_settings.thread_list_width.take().is_some() {
            ui_settings::save(&self.ui_settings);
            cx.notify();
        }
    }

    fn render_chat_workspace(
        &mut self,
        workspace_width: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let contact_panel_open = self.groups.details_open && self.contacts.detail.is_some();
        let layout = chat_workspace_layout_with_panels_and_threads(
            workspace_width,
            self.groups.details_open,
            self.groups.members_open,
            contact_panel_open,
            self.ui_settings.thread_list_width,
        );
        let compact = layout.compact_header;
        let threads_width = layout.threads_width;
        let threads_min_width = layout.threads_min_width;
        let threads_max_width = layout.threads_max_width;
        let threads = self.render_threads(threads_width, cx);
        let threads_pane = div()
            .relative()
            .w(px(threads_width))
            .h_full()
            .flex_shrink_0()
            .child(threads)
            .child(
                resize_handle("threads-resize-handle", Axis::Horizontal)
                    .inside(HandleEdge::Trailing)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &MouseDownEvent, _, _| {
                            this.begin_threads_resize(event.position.x, threads_width);
                        }),
                    )
                    .on_double_click(cx.listener(|this, _, _, cx| this.reset_threads_width(cx)))
                    .on_drag(ThreadsResizeDrag, |drag, _, _, cx| {
                        cx.stop_propagation();
                        cx.new(|_| drag.clone())
                    }),
            );
        let messages = self.render_messages(compact, cx);
        let attachments = self.attachments.clone();
        let thread_search = self
            .groups
            .thread_search_open
            .then(|| self.render_thread_search_panel(cx).into_any_element());
        let side_panel: Option<AnyElement> = if self.groups.members_open {
            Some(
                self.render_group_members_panel(layout.members_width, cx)
                    .into_any_element(),
            )
        } else if self.groups.details_open {
            if self.contacts.detail.is_some() {
                Some(
                    self.render_contact_profile_panel(layout.contact_width, cx)
                        .into_any_element(),
                )
            } else {
                Some(
                    self.render_thread_details_panel(layout.details_width, cx)
                        .into_any_element(),
                )
            }
        } else {
            None
        };
        let reply_preview = self.reply_preview();
        let mention_picker = (self.groups.mention_picker_open && self.active_thread_is_group())
            .then(|| self.render_mention_picker(cx).into_any_element());
        let is_group = self.active_thread_is_group();
        let mention_allowed = self
            .state
            .selected_thread
            .as_deref()
            .is_some_and(|id| self.member_mention_allowed(id));
        let send_denied = self.groups.send_denied;
        let support_mark = self.render_support_mark_bar(compact, cx);
        let active = self.active_thread().cloned();
        if let (Some(account_id), Some(username)) = (
            self.state.account.clone(),
            active.as_ref().and_then(thread_avatar_username),
        ) {
            self.load_avatar(account_id, username.to_owned(), cx);
        }
        let header_avatar_identity = self.state.account.as_ref().and_then(|account_id| {
            active
                .as_ref()
                .and_then(thread_avatar_username)
                .map(|username| (account_id.clone(), username.to_owned()))
        });
        let live = self.stream_status == "live";
        let header_px = if compact { 12.0 } else { 18.0 };
        let header_gap = if compact { 8.0 } else { 12.0 };
        let header_icon_size = if compact { 28.0 } else { 32.0 };
        let details_tooltip = if active.as_ref().is_some_and(|thread| thread.kind == "group") {
            i18n::t("Chat details")
        } else {
            i18n::t("Contact profile")
        };

        // Compact conversation header. With no selected chat the pane stays
        // intentionally empty, matching the native WeChat welcome state.
        let header = h_flex()
            .h(px(56.))
            .flex_shrink_0()
            .px(px(header_px))
            .gap(px(header_gap))
            .border_b_1()
            .border_color(theme::border())
            .bg(theme::background())
            .when_some(active.clone(), |this, thread| {
                let title = search_ui::thread_name(&thread);
                let unread = thread.unread_count.unwrap_or(0).max(0);
                let subtitle = if unread > 0 {
                    trf!("{} · {} unread", thread_kind_text(&thread), unread)
                } else {
                    thread_kind_text(&thread).to_owned()
                };
                this.child(
                    div()
                        .id("chat-header-avatar")
                        .relative()
                        .size(px(if compact { 32.0 } else { 36.0 }))
                        .flex_shrink_0()
                        .rounded(px(avatar_radius(if compact { 32.0 } else { 36.0 })))
                        .cursor_pointer()
                        .hover(|style| style.opacity(0.82))
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_details_panel(cx)))
                        .child(self.render_avatar(
                            header_avatar_identity.as_ref(),
                            &title,
                            if compact { 32.0 } else { 36.0 },
                            14.,
                        ))
                        .child(
                            div()
                                .absolute()
                                .left(px(-1.))
                                .bottom(px(-1.))
                                .size(px(10.))
                                .rounded_full()
                                .border_1()
                                .border_color(theme::panel())
                                .bg(if live {
                                    theme::success()
                                } else {
                                    theme::muted_soft()
                                }),
                        ),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w(px(0.))
                        .gap(px(2.))
                        .child(
                            div()
                                .truncate()
                                .text_size(px(14.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(title),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(px(11.5))
                                .text_color(theme::muted())
                                .child(subtitle),
                        ),
                )
            })
            .when(active.is_some(), |this| {
                this.child(
                    h_flex()
                        .flex_shrink_0()
                        .gap(px(if compact { 4.0 } else { 8.0 }))
                        .when_some(support_mark, |this, bar| this.child(bar))
                        .child({
                            let target = self.ui_settings.translate_target.clone();
                            let target_for_menu = target.clone();
                            let view_for_menu = cx.entity().downgrade();
                            let view_for_open = view_for_menu.clone();
                            let trigger = Button::new("chat-translate-language")
                                .icon(IconName::Languages)
                                .label(translation_target_short(&target))
                                .ghost()
                                .small()
                                .rounded(px(10.))
                                .text_color(if self.translation_menu_open {
                                    theme::accent()
                                } else {
                                    theme::muted()
                                })
                                .tooltip(trf!(
                                    "Translation language: {}",
                                    i18n::t(ui_settings::translation_language_label(&target))
                                ));
                            Popover::new("chat-translate-language-popover")
                                .appearance(false)
                                .overlay_closable(true)
                                .anchor(Anchor::TopRight)
                                .offset(px(6.))
                                .flex_shrink_0()
                                .open(self.translation_menu_open)
                                .trigger(trigger)
                                .on_open_change(move |open, _, cx| {
                                    let view = view_for_open.clone();
                                    let _ = view.update(cx, |this, cx| {
                                        if this.translation_menu_open != *open {
                                            this.translation_menu_open = *open;
                                            cx.notify();
                                        }
                                    });
                                })
                                .content(move |_, _, _| {
                                    translation_language_panel(
                                        target_for_menu.clone(),
                                        view_for_menu.clone(),
                                    )
                                })
                        })
                        .child(
                            self.icon_button(
                                "chat-search",
                                IconName::Search,
                                i18n::t("Search this chat"),
                            )
                            .size(px(header_icon_size))
                            .on_click(cx.listener(
                                |this, _, window, cx| this.toggle_thread_search(window, cx),
                            )),
                        )
                        .child(
                            self.icon_button("chat-details", IconName::PanelRight, details_tooltip)
                                .size(px(header_icon_size))
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.toggle_details_panel(cx)),
                                ),
                        )
                        .child(
                            self.icon_button(
                                "chat-refresh",
                                IconName::RefreshCw,
                                i18n::t("Refresh chat"),
                            )
                            .size(px(header_icon_size))
                            .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                        ),
                )
            });

        let composer =
            v_flex()
                .flex_shrink_0()
                .px(px(if compact { 12.0 } else { 18.0 }))
                .pb(px(if compact { 12.0 } else { 16.0 }))
                .gap(px(6.))
                .when_some(mention_picker, |this, picker| {
                    this.child(
                        div()
                            .rounded(px(14.))
                            .border_1()
                            .border_color(theme::border_strong())
                            .bg(theme::panel_elevated())
                            .overflow_hidden()
                            .child(picker),
                    )
                })
                .child(
                    v_flex()
                        .w_full()
                        .px(px(if compact { 10.0 } else { 14.0 }))
                        .pt(px(if compact { 8.0 } else { 10.0 }))
                        .pb(px(if compact { 6.0 } else { 8.0 }))
                        .gap(px(if compact { 6.0 } else { 8.0 }))
                        .rounded(px(if compact { 10.0 } else { 12.0 }))
                        .border_1()
                        .border_color(theme::border())
                        .bg(theme::composer_background())
                        .when_some(reply_preview, |this, preview| {
                            this.child(
                                h_flex()
                                    .px(px(10.))
                                    .py(px(6.))
                                    .gap(px(8.))
                                    .rounded(px(10.))
                                    .bg(theme::panel_soft())
                                    .text_size(px(11.5))
                                    .text_color(theme::text_soft())
                                    .child(div().flex_1().min_w(px(0.)).truncate().child(preview))
                                    .child(
                                        Button::new("reply-cancel")
                                            .icon(IconName::X)
                                            .ghost()
                                            .size(px(22.))
                                            .rounded(px(6.))
                                            .text_color(theme::muted())
                                            .tooltip(i18n::t("Cancel quote"))
                                            .on_click(
                                                cx.listener(|this, _, _, cx| this.cancel_reply(cx)),
                                            ),
                                    ),
                            )
                        })
                        .when(!attachments.is_empty(), |this| {
                            this.child(h_flex().flex_wrap().gap(px(6.)).children(
                                attachments.into_iter().map(|attachment| {
                                    let remove_id = attachment.id.clone();
                                    h_flex()
                                        .gap(px(6.))
                                        .px(px(8.))
                                        .py(px(3.))
                                        .rounded(px(9.))
                                        .border_1()
                                        .border_color(theme::border())
                                        .bg(theme::panel_soft())
                                        .text_size(px(11.5))
                                        .text_color(theme::text_soft())
                                        .child(format!(
                                            "{} · {} · {}",
                                            attachment.name,
                                            i18n::t(attachment.kind.label()),
                                            format_bytes(attachment.size)
                                        ))
                                        .child(
                                            Button::new(SharedString::from(format!(
                                                "{}-remove",
                                                attachment.id
                                            )))
                                            .icon(IconName::X)
                                            .ghost()
                                            .size(px(18.))
                                            .rounded(px(999.))
                                            .text_color(theme::muted_soft())
                                            .tooltip(i18n::t("Remove"))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.remove_attachment(&remove_id);
                                                cx.notify();
                                            })),
                                        )
                                }),
                            ))
                        })
                        .child(
                            Input::new(&self.input_state)
                                .appearance(false)
                                .bordered(false)
                                .w_full(),
                        )
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .justify_between()
                                .gap(px(8.))
                                .child(
                                    h_flex()
                                        .items_center()
                                        .gap(px(3.))
                                        .child(
                                            self.icon_button(
                                                "attach",
                                                IconName::Paperclip,
                                                i18n::t("Attach files"),
                                            )
                                            .size(px(30.))
                                            .rounded(px(9.))
                                            .on_click(
                                                cx.listener(|this, _, _, cx| {
                                                    this.pick_attachments(cx)
                                                }),
                                            ),
                                        )
                                        .when(is_group && mention_allowed, |this| {
                                            this.child(
                                                self.icon_button(
                                                    "composer-mention",
                                                    IconName::AtSign,
                                                    i18n::t("Mention someone"),
                                                )
                                                .size(px(30.))
                                                .rounded(px(9.))
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.toggle_mention_picker(cx)
                                                })),
                                            )
                                        })
                                        .when(is_group, |this| {
                                            this.child(
                                                self.icon_button(
                                                    "composer-members",
                                                    IconName::Users,
                                                    i18n::t("Members"),
                                                )
                                                .size(px(30.))
                                                .rounded(px(9.))
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.toggle_member_panel(cx)
                                                })),
                                            )
                                        }),
                                )
                                .child(
                                    h_flex()
                                        .items_center()
                                        .gap(px(if compact { 6.0 } else { 10.0 }))
                                        .min_w(px(0.))
                                        .when(!compact, |this| {
                                            this.child(
                                                div()
                                                    .min_w(px(0.))
                                                    .truncate()
                                                    .text_size(px(10.5))
                                                    .text_color(if send_denied {
                                                        theme::warning_text()
                                                    } else {
                                                        theme::muted_soft()
                                                    })
                                                    .child(if send_denied {
                                                        i18n::t("Sending is disabled after a permission refusal")
                                                    } else {
                                                        i18n::t("Enter to send · Shift + Enter for a new line")
                                                    }),
                                            )
                                        })
                                        .child(
                                            Button::new("send")
                                                .icon(IconName::Send)
                                                .primary()
                                                .rounded(px(8.))
                                                .size(px(32.))
                                                .tooltip(if send_denied {
                                                    i18n::t("Send disabled")
                                                } else {
                                                    i18n::t("Send")
                                                })
                                                .disabled(send_denied)
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.send(window, cx)
                                                })),
                                        ),
                                ),
                        ),
                );

        let root = div()
            .id("chat-workspace")
            .relative()
            .flex_1()
            .min_h(px(0.))
            .flex()
            .flex_row()
            .child(threads_pane)
            .child(
                v_flex()
                    .relative()
                    .flex_1()
                    .min_w(px(0.))
                    .min_h(px(0.))
                    .bg(theme::chat_backdrop())
                    .child(header)
                    .when_some(thread_search, |this, panel| {
                        this.child(
                            div()
                                .flex_shrink_0()
                                .bg(theme::panel_soft())
                                .border_b_1()
                                .border_color(theme::border())
                                .child(panel),
                        )
                    })
                    .child(messages)
                    .when(active.is_some(), |this| this.child(composer)),
            )
            .on_drag_move(cx.listener(
                move |this, event: &DragMoveEvent<ThreadsResizeDrag>, _, cx| {
                    this.drag_threads_width(
                        event.event.position.x,
                        threads_min_width,
                        threads_max_width,
                        cx,
                    );
                },
            ))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.finish_threads_resize(cx)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.finish_threads_resize(cx)),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                if this.threads_resize_origin.is_some()
                    && event.pressed_button != Some(MouseButton::Left)
                {
                    this.finish_threads_resize(cx);
                }
            }));
        if let Some(panel) = side_panel {
            if layout.side_panel_overlay {
                root.child(
                    div()
                        .absolute()
                        .top_0()
                        .right_0()
                        .bottom_0()
                        .shadow_lg()
                        .child(panel),
                )
            } else {
                root.child(panel)
            }
        } else {
            root
        }
    }
}
