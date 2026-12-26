//! Read-only Moments feed built from the account's stored WeChat profile.
//!
//! Photos, video posters and avatars come from verified hub endpoints. The
//! view never writes to the official profile: there are no like, comment,
//! publish or delete actions here.

use super::*;
use wechat_hub_client::{
    models::{Moment, MomentComment, MomentLike, MomentLocation, MomentMediaItem, MomentShare},
    support::store::{local_clock, now_millis},
};

const MOMENTS_PAGE_SIZE: usize = 20;
const MOMENTS_COLUMN_WIDTH: f32 = 760.0;
const MOMENTS_STATE_CARD_WIDTH: f32 = 540.0;
const MOMENTS_COMPACT_BREAKPOINT: f32 = 720.0;
const MOMENT_COPY_COLLAPSE_CHARS: usize = 280;
const MOMENT_COPY_COLLAPSE_LINES: usize = 5;
const MAX_MEDIA_IN_FLIGHT: usize = 12;
const MAX_AVATAR_IN_FLIGHT: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq)]
struct MomentsLayout {
    compact: bool,
    horizontal_padding: f32,
    feed_padding_top: f32,
    card_padding: f32,
    card_gap: f32,
    avatar_size: f32,
}

impl MomentsLayout {
    fn for_workspace(width: f32) -> Self {
        let compact = width < MOMENTS_COMPACT_BREAKPOINT;
        Self {
            compact,
            horizontal_padding: if compact { 16.0 } else { 24.0 },
            feed_padding_top: if compact { 14.0 } else { 24.0 },
            card_padding: if compact { 15.0 } else { 20.0 },
            card_gap: if compact { 10.0 } else { 14.0 },
            avatar_size: if compact { 38.0 } else { 42.0 },
        }
    }
}

#[derive(Default)]
pub(super) struct MomentsState {
    pub items: Vec<Moment>,
    pub cursor: Option<String>,
    pub loading: bool,
    pub more_loading: bool,
    pub error: Option<String>,
    pub error_is_append: bool,
    pub loaded: bool,
    pub loaded_account: Option<String>,
    pub seq: u64,
    pub media_images: HashMap<String, Arc<RenderImage>>,
    pub media_errors: HashSet<String>,
    pub media_loading: HashSet<String>,
    pub media_seq: u64,
    pub avatars: HashMap<String, Arc<RenderImage>>,
    pub avatar_loading: HashSet<String>,
    pub avatar_attempted: HashSet<String>,
    pub avatar_seq: u64,
    pub expanded: HashSet<String>,
}

impl MomentsState {
    pub(super) fn reset_for_account(&mut self, account: Option<&str>) {
        self.items.clear();
        self.cursor = None;
        self.loading = false;
        self.more_loading = false;
        self.error = None;
        self.error_is_append = false;
        self.loaded = false;
        self.loaded_account = account.map(str::to_owned);
        self.seq = self.seq.wrapping_add(1);
        self.media_images.clear();
        self.media_errors.clear();
        self.media_loading.clear();
        self.media_seq = self.media_seq.wrapping_add(1);
        self.avatars.clear();
        self.avatar_loading.clear();
        self.avatar_attempted.clear();
        self.avatar_seq = self.avatar_seq.wrapping_add(1);
        self.expanded.clear();
    }
}

fn merge_moments(previous: Vec<Moment>, next: Vec<Moment>) -> Vec<Moment> {
    let mut merged: Vec<Moment> = Vec::with_capacity(previous.len() + next.len());
    let mut index_by_id: HashMap<String, usize> = HashMap::new();
    for item in previous {
        index_by_id.insert(item.id.clone(), merged.len());
        merged.push(item);
    }
    for item in next {
        if item.id.is_empty() {
            merged.push(item);
            continue;
        }
        if let Some(index) = index_by_id.get(&item.id).copied() {
            merged[index] = item;
        } else {
            index_by_id.insert(item.id.clone(), merged.len());
            merged.push(item);
        }
    }
    merged
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

fn moment_user_name(
    user: &str,
    name: Option<&str>,
    own_username: Option<&str>,
    own_alias: Option<&str>,
) -> String {
    if let Some(name) = non_empty(name) {
        return name.to_owned();
    }
    if own_username.is_some_and(|own| own == user)
        && let Some(alias) = non_empty(own_alias)
    {
        return alias.to_owned();
    }
    user.to_owned()
}

fn moment_author_name(
    post: &Moment,
    own_username: Option<&str>,
    own_alias: Option<&str>,
) -> String {
    moment_user_name(
        &post.author,
        post.author_name.as_deref(),
        own_username,
        own_alias,
    )
}

fn format_moment_duration(seconds: Option<f64>) -> String {
    let Some(seconds) = seconds.filter(|value| value.is_finite() && *value > 0.0) else {
        return String::new();
    };
    let whole = seconds.round() as u64;
    format!("{}:{:02}", whole / 60, whole % 60)
}

fn format_moment_location(location: &MomentLocation) -> String {
    non_empty(location.name.as_deref())
        .or_else(|| non_empty(location.city.as_deref()))
        .or_else(|| non_empty(location.address.as_deref()))
        .unwrap_or_default()
        .to_owned()
}

/// Formats a post timestamp against `now_ms` using local calendar days.
fn format_moment_time(created_at: i64, now_ms: i64) -> String {
    if created_at <= 0 {
        return String::new();
    }
    let created_ms = created_at.saturating_mul(1000);
    let diff_seconds = (now_ms.saturating_sub(created_ms)).div_euclid(1000);
    if (-60..60).contains(&diff_seconds) {
        return i18n::t("Just now");
    }
    if (60..3600).contains(&diff_seconds) {
        return trf!("{} minutes ago", diff_seconds / 60);
    }
    let (year, month, day, _, _) = local_clock(created_ms);
    let (now_year, now_month, now_day, _, _) = local_clock(now_ms);
    if (3600..86_400).contains(&diff_seconds)
        && (year, month, day) == (now_year, now_month, now_day)
    {
        return trf!("{} hours ago", diff_seconds / 3600);
    }
    let (yesterday_year, yesterday_month, yesterday_day, _, _) =
        local_clock(now_ms.saturating_sub(86_400_000));
    if (year, month, day) == (yesterday_year, yesterday_month, yesterday_day) {
        return i18n::t("Yesterday");
    }
    if (0..7 * 86_400).contains(&diff_seconds) {
        return trf!("{} days ago", diff_seconds / 86_400);
    }
    if year == now_year {
        format!("{month}/{day}")
    } else {
        format!("{year}/{month}/{day}")
    }
}

fn should_collapse_moment_copy(text: &str) -> bool {
    text.chars().count() > MOMENT_COPY_COLLAPSE_CHARS
        || text.lines().count() > MOMENT_COPY_COLLAPSE_LINES
}

fn moment_copy_preview(text: &str) -> String {
    let mut preview = String::new();
    let mut chars = 0usize;
    for (line_index, line) in text.lines().enumerate() {
        if line_index >= MOMENT_COPY_COLLAPSE_LINES || chars >= MOMENT_COPY_COLLAPSE_CHARS {
            break;
        }
        if line_index > 0 {
            preview.push('\n');
        }
        for ch in line.chars() {
            if chars >= MOMENT_COPY_COLLAPSE_CHARS {
                break;
            }
            preview.push(ch);
            chars += 1;
        }
    }
    preview.push('…');
    preview
}

fn share_kind_label(kind: &str) -> String {
    let label = match kind {
        "link" => "Link",
        "article" => "Article",
        "channels" => "Channels",
        "music" => "Music",
        "ting_listen" => "Ting audio",
        "ting_category" => "Ting playlist",
        "channels_live" => "Channels live",
        "mini_program" => "Mini Program",
        "lite_app" => "LiteApp",
        "note" => "Note",
        _ => "Shared",
    };
    i18n::t(label)
}

fn format_likes_summary(
    likes: &[MomentLike],
    own_username: Option<&str>,
    own_alias: Option<&str>,
) -> String {
    if likes.is_empty() {
        return String::new();
    }
    let separator = if i18n::locale() == Locale::Zh {
        "、"
    } else {
        ", "
    };
    let names: Vec<String> = likes
        .iter()
        .map(|like| moment_user_name(&like.user, like.name.as_deref(), own_username, own_alias))
        .collect();
    if names.len() <= 8 {
        return names.join(separator);
    }
    trf!(
        "{} and {} others",
        names[..8].join(separator),
        names.len() - 8
    )
}

fn moment_comment_text(
    comment: &MomentComment,
    comments: &[MomentComment],
    own_username: Option<&str>,
    own_alias: Option<&str>,
) -> String {
    let author = moment_user_name(
        &comment.user,
        comment.name.as_deref(),
        own_username,
        own_alias,
    );
    let mut body = comment.text.trim().to_owned();
    if body.is_empty() {
        if comment.image_count > 0 {
            body = i18n::t("[Image]");
        } else if !comment.stickers.is_empty() {
            body = i18n::t("[Sticker]");
        }
    }
    if body.is_empty() {
        body.push('…');
    }
    if let Some(reply) = &comment.reply_to
        && !reply.user.trim().is_empty()
    {
        let reply_name = comments
            .iter()
            .find(|other| other.user == reply.user && non_empty(other.name.as_deref()).is_some())
            .and_then(|other| non_empty(other.name.as_deref()))
            .map(str::to_owned)
            .unwrap_or_else(|| moment_user_name(&reply.user, None, own_username, own_alias));
        return trf!("{} replied to {}: {}", author, reply_name, body);
    }
    trf!("{}: {}", author, body)
}

fn moments_error_message(error: &anyhow::Error) -> String {
    if let Some(api) = error
        .chain()
        .find_map(|cause| cause.downcast_ref::<HubApiError>())
    {
        match api.code.as_deref() {
            Some("profile_keys_missing")
            | Some("profile_keys_unavailable")
            | Some("profile_unavailable")
            | Some("profile_database_unavailable")
            | Some("profile_database_password_required")
            | Some("official_profile_not_found")
            | Some("official_profile_in_use")
            | Some("account_profile_mismatch") => {
                return i18n::t("No WeChat profile is available for this account yet.");
            }
            Some("forbidden") => {
                return i18n::t("This connection cannot read Moments.");
            }
            _ => {}
        }
    }
    trf!("Could not read Moments: {}", user_error_detail(error))
}

fn moment_media_key(post: &Moment, item: &MomentMediaItem) -> String {
    format!("{}:{}", post.id, item.index)
}

fn moment_name_color() -> Hsla {
    if theme::is_light() {
        theme::color(0x576b95)
    } else {
        theme::color(0x7d90a9)
    }
}

fn text_tooltip(text: String) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    move |_, cx| {
        let text = text.clone();
        cx.new(|_| gpui_kit::component::tooltip::Tooltip::new(text))
            .into()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct SingleMediaLayout {
    width: Option<f32>,
    max_width: f32,
    ratio: f32,
}

fn single_media_layout(item: &MomentMediaItem) -> SingleMediaLayout {
    if item.kind == "video" {
        return SingleMediaLayout {
            width: None,
            max_width: 520.0,
            ratio: 16.0 / 9.0,
        };
    }
    match (item.width, item.height) {
        (Some(width), Some(height)) if width > 0 && height > 0 => {
            let ratio = width as f32 / height as f32;
            if ratio < 1.0 {
                SingleMediaLayout {
                    width: Some(248.0),
                    max_width: 248.0,
                    ratio: ratio.clamp(0.6, 1.0),
                }
            } else {
                SingleMediaLayout {
                    width: None,
                    max_width: 520.0,
                    ratio: ratio.clamp(1.0, 2.1),
                }
            }
        }
        _ => SingleMediaLayout {
            width: None,
            max_width: 440.0,
            ratio: 4.0 / 3.0,
        },
    }
}

fn moments_state_card(compact: bool) -> Div {
    v_flex()
        .w_full()
        .max_w(px(MOMENTS_STATE_CARD_WIDTH))
        .items_center()
        .rounded(px(20.0))
        .border_1()
        .border_color(theme::border())
        .bg(theme::panel_elevated())
        .shadow_sm()
        .px(px(if compact { 24.0 } else { 38.0 }))
        .py(px(if compact { 30.0 } else { 40.0 }))
}

fn moments_state_shell(content: AnyElement, layout: MomentsLayout) -> AnyElement {
    h_flex()
        .id("moments-state")
        .w_full()
        .flex_1()
        .min_h(px(0.0))
        .items_center()
        .justify_center()
        .overflow_y_scrollbar()
        .px(px(layout.horizontal_padding))
        .py(px(24.0))
        .child(content)
        .into_any_element()
}

fn moments_state_icon(icon: IconName, color: Hsla, background: Hsla) -> Div {
    div()
        .size(px(72.0))
        .flex_shrink_0()
        .rounded(px(22.0))
        .border_1()
        .border_color(theme::border())
        .bg(background)
        .shadow_xs()
        .flex()
        .items_center()
        .justify_center()
        .child(Icon::new(icon).size(px(30.0)).text_color(color))
}

fn moments_empty_illustration() -> impl IntoElement {
    div()
        .relative()
        .w(px(196.0))
        .h(px(140.0))
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .absolute()
                .size(px(112.0))
                .rounded_full()
                .bg(theme::accent_faint()),
        )
        .child(
            div()
                .absolute()
                .left(px(18.0))
                .top(px(28.0))
                .w(px(76.0))
                .h(px(90.0))
                .rounded(px(18.0))
                .border_1()
                .border_color(theme::border())
                .bg(theme::panel_soft())
                .shadow_xs(),
        )
        .child(
            v_flex()
                .absolute()
                .right(px(10.0))
                .top(px(13.0))
                .w(px(98.0))
                .h(px(70.0))
                .gap(px(6.0))
                .rounded(px(16.0))
                .border_1()
                .border_color(theme::border())
                .bg(theme::panel())
                .shadow_sm()
                .px(px(12.0))
                .py(px(11.0))
                .child(
                    h_flex()
                        .items_center()
                        .gap(px(5.0))
                        .child(
                            div()
                                .size(px(12.0))
                                .rounded_full()
                                .border_1()
                                .border_color(theme::accent_alpha(0.24))
                                .bg(theme::accent_soft()),
                        )
                        .child(
                            div()
                                .w(px(34.0))
                                .h(px(5.0))
                                .rounded_full()
                                .bg(theme::panel_soft()),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .h(px(5.0))
                        .rounded_full()
                        .bg(theme::panel_soft()),
                )
                .child(
                    div()
                        .w(px(52.0))
                        .h(px(5.0))
                        .rounded_full()
                        .bg(theme::panel_soft()),
                ),
        )
        .child(
            div()
                .relative()
                .size(px(80.0))
                .rounded(px(24.0))
                .border_1()
                .border_color(theme::border_strong())
                .bg(theme::panel_elevated())
                .shadow_sm()
                .flex()
                .items_center()
                .justify_center()
                .child(img(assets::MOMENTS_ICON_SVG).size(px(42.0))),
        )
}

impl ChatView {
    pub(super) fn moments_view_activated(&mut self, cx: &mut Context<Self>) {
        if !self.state.is_signed_in() || self.hub.is_none() {
            return;
        }
        if self.moments.loading || self.moments.more_loading || self.moments.error.is_some() {
            return;
        }
        if self.moments.loaded
            && self.moments.loaded_account.as_deref() == self.state.account.as_deref()
        {
            return;
        }
        self.load_moments(false, cx);
    }

    pub(super) fn refresh_moments(&mut self, cx: &mut Context<Self>) {
        if !self.state.is_signed_in() || self.hub.is_none() {
            return;
        }
        self.moments.media_errors.clear();
        self.moments.media_loading.clear();
        self.moments.media_seq = self.moments.media_seq.wrapping_add(1);
        self.load_moments(false, cx);
        cx.notify();
    }

    fn load_moments(&mut self, append: bool, cx: &mut Context<Self>) {
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            return;
        };
        if !self.state.is_signed_in() {
            return;
        }
        if append
            && (self.moments.loading || self.moments.more_loading || self.moments.cursor.is_none())
        {
            return;
        }
        let cursor = if append {
            self.moments.cursor.clone()
        } else {
            None
        };
        self.moments.seq = self.moments.seq.wrapping_add(1);
        let seq = self.moments.seq;
        if append {
            self.moments.more_loading = true;
        } else {
            self.moments.loading = true;
            self.moments.more_loading = false;
        }
        self.moments.error = None;
        self.moments.error_is_append = false;
        let request_cursor = cursor.clone();
        let task_account = account.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    hub.list_moments(
                        &task_account,
                        None,
                        request_cursor.as_deref(),
                        MOMENTS_PAGE_SIZE,
                    )
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if seq != this.moments.seq
                    || this.state.account.as_deref() != Some(account.as_str())
                {
                    return;
                }
                this.moments.loading = false;
                this.moments.more_loading = false;
                match result {
                    Ok(page) => {
                        let next = page
                            .next
                            .filter(|next| !next.is_empty() && Some(next) != cursor.as_ref());
                        if append {
                            let previous = std::mem::take(&mut this.moments.items);
                            this.moments.items = merge_moments(previous, page.items);
                        } else {
                            this.moments.items = page.items;
                            this.moments.expanded.clear();
                        }
                        this.moments.cursor = next;
                        this.moments.loaded = true;
                        this.moments.loaded_account = Some(account.clone());
                        this.moments.error = None;
                        this.moments.error_is_append = false;
                        this.trace(serde_json::json!({
                            "event": "moments.list",
                            "count": this.moments.items.len(),
                            "append": append,
                        }));
                    }
                    Err(error) => {
                        if !append && this.moments.items.is_empty() {
                            this.moments.loaded = false;
                        }
                        this.moments.error_is_append = append;
                        this.moments.error = Some(moments_error_message(&error));
                        this.trace(serde_json::json!({
                            "event": "moments.list.error",
                            "error": format!("{error:#}"),
                            "append": append,
                        }));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn toggle_moment_expanded(&mut self, id: String, cx: &mut Context<Self>) {
        if !self.moments.expanded.remove(&id) {
            self.moments.expanded.insert(id);
        }
        cx.notify();
    }

    fn ensure_moment_avatar(&mut self, username: &str, cx: &mut Context<Self>) {
        let username = username.trim();
        if username.is_empty()
            || self.moments.avatars.contains_key(username)
            || self.moments.avatar_loading.contains(username)
            || self.moments.avatar_attempted.contains(username)
            || self.moments.avatar_loading.len() >= MAX_AVATAR_IN_FLIGHT
        {
            return;
        }
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            return;
        };
        let seq = self.moments.avatar_seq;
        let username = username.to_owned();
        let task_username = username.clone();
        let task_account = account.clone();
        self.moments.avatar_loading.insert(username.clone());
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let bytes = hub.get_avatar(&task_account, &task_username)?;
                    bytes
                        .map(|bytes| media_ui::decode_image(&bytes).map(|decoded| decoded.image))
                        .transpose()
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if seq != this.moments.avatar_seq
                    || this.state.account.as_deref() != Some(account.as_str())
                {
                    return;
                }
                this.moments.avatar_loading.remove(&username);
                this.moments.avatar_attempted.insert(username.clone());
                if let Ok(Some(image)) = result {
                    this.moments.avatars.insert(username, image);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn ensure_moment_media(
        &mut self,
        post: &Moment,
        item: &MomentMediaItem,
        cx: &mut Context<Self>,
    ) {
        let key = moment_media_key(post, item);
        if self.moments.media_images.contains_key(&key)
            || self.moments.media_errors.contains(&key)
            || self.moments.media_loading.contains(&key)
            || self.moments.media_loading.len() >= MAX_MEDIA_IN_FLIGHT
        {
            return;
        }
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            return;
        };
        let seq = self.moments.media_seq;
        let task_account = account.clone();
        let post_id = post.id.clone();
        let index = item.index as usize;
        let is_video = item.kind == "video";
        self.moments.media_loading.insert(key.clone());
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let variants: &[&str] = if is_video {
                        &["thumb"]
                    } else {
                        &["thumb", "full"]
                    };
                    let mut bytes = None;
                    let mut last_error = None;
                    for variant in variants {
                        match hub.moment_media_content(&task_account, &post_id, index, variant) {
                            Ok(found) => {
                                bytes = Some(found);
                                break;
                            }
                            Err(error) => {
                                let not_cached = error
                                    .chain()
                                    .find_map(|cause| cause.downcast_ref::<HubApiError>())
                                    .is_some_and(|api| {
                                        api.status == 404
                                            || api.code.as_deref() == Some("media_not_cached")
                                    });
                                last_error = Some(error);
                                if !not_cached {
                                    break;
                                }
                            }
                        }
                    }
                    match bytes {
                        Some(bytes) => media_ui::decode_image(&bytes).map(|decoded| decoded.image),
                        None => Err(last_error
                            .unwrap_or_else(|| anyhow::anyhow!("moment media unavailable"))),
                    }
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if seq != this.moments.media_seq
                    || this.state.account.as_deref() != Some(account.as_str())
                {
                    return;
                }
                this.moments.media_loading.remove(&key);
                match result {
                    Ok(image) => {
                        this.moments.media_errors.remove(&key);
                        this.moments.media_images.insert(key, image);
                    }
                    Err(_) => {
                        this.moments.media_errors.insert(key);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn ensure_moment_assets(&mut self, cx: &mut Context<Self>) {
        if self.hub.is_none() || self.state.account.is_none() {
            return;
        }
        let items = self.moments.items.clone();
        for post in &items {
            self.ensure_moment_avatar(&post.author, cx);
            for item in post.media.iter().take(9) {
                self.ensure_moment_media(post, item, cx);
            }
        }
    }

    pub(super) fn render_moments(
        &mut self,
        workspace_width: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let layout = MomentsLayout::for_workspace(workspace_width);
        if self.state.is_signed_in()
            && self.moments.loaded_account.as_deref() == self.state.account.as_deref()
            && !self.moments.loaded
            && !self.moments.loading
            && self.moments.error.is_none()
        {
            self.load_moments(false, cx);
        }
        let header = self.render_moments_header(layout, cx);
        let body = self.render_moments_body(layout, cx);
        v_flex()
            .size_full()
            .min_h(px(0.))
            .bg(theme::background())
            .text_color(theme::text())
            .child(header)
            .child(body)
    }

    fn render_moments_header(&self, layout: MomentsLayout, cx: &mut Context<Self>) -> AnyElement {
        let compact = layout.compact;
        let loading = self.moments.loading;
        let show_refresh = !self.moments.items.is_empty();
        let icon_size = if compact { 36.0 } else { 40.0 };
        let title = h_flex()
            .flex_1()
            .min_w(px(0.0))
            .items_center()
            .gap(px(11.0))
            .child(
                div()
                    .size(px(icon_size))
                    .flex_shrink_0()
                    .rounded(px(12.0))
                    .border_1()
                    .border_color(theme::accent_alpha(0.16))
                    .bg(theme::accent_soft())
                    .shadow_xs()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(img(assets::MOMENTS_ICON_SVG).size(px(if compact {
                        21.0
                    } else {
                        24.0
                    }))),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w(px(0.0))
                    .gap(px(2.0))
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(8.0))
                            .min_w(px(0.0))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(if compact { 20.0 } else { 22.0 }))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(theme::text())
                                    .child(i18n::t("Moments")),
                            )
                            .child(
                                h_flex()
                                    .flex_shrink_0()
                                    .items_center()
                                    .gap(px(4.0))
                                    .rounded_full()
                                    .border_1()
                                    .border_color(theme::border())
                                    .bg(theme::panel_soft())
                                    .px(px(7.0))
                                    .py(px(2.0))
                                    .child(
                                        Icon::new(IconName::Lock)
                                            .size(px(10.0))
                                            .text_color(theme::muted()),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(10.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme::muted())
                                            .child(i18n::t("Read-only")),
                                    ),
                            ),
                    )
                    .when(!compact, |this| {
                        this.child(
                            div()
                                .truncate()
                                .text_size(px(11.5))
                                .text_color(theme::muted())
                                .child(i18n::t("Moments from your WeChat friends")),
                        )
                    }),
            );

        let mut header = h_flex()
            .w_full()
            .flex_shrink_0()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .border_b_1()
            .border_color(theme::border())
            .bg(theme::background())
            .px(px(layout.horizontal_padding))
            .py(px(if compact { 10.0 } else { 12.0 }))
            .child(title);

        if show_refresh {
            let tooltip = if loading {
                i18n::t("Loading Moments…")
            } else {
                i18n::t("Refresh Moments")
            };
            let button = Button::new("moments-refresh")
                .icon(IconName::RefreshCw)
                .outline()
                .rounded(px(10.0))
                .border_color(theme::border())
                .bg(theme::panel_elevated())
                .text_color(theme::text_soft())
                .disabled(loading)
                .tooltip(tooltip)
                .on_click(cx.listener(|this, _, _, cx| {
                    if !this.moments.loading {
                        this.refresh_moments(cx);
                    }
                }));
            header = header.child(if compact {
                button.size(px(36.0)).into_any_element()
            } else {
                button
                    .label(if loading {
                        i18n::t("Loading…")
                    } else {
                        i18n::t("Refresh Moments")
                    })
                    .h(px(36.0))
                    .into_any_element()
            });
        }

        header.into_any_element()
    }

    fn render_moments_body(&mut self, layout: MomentsLayout, cx: &mut Context<Self>) -> AnyElement {
        let compact = layout.compact;
        if !self.state.is_signed_in() {
            let card = moments_state_card(compact)
                .child(moments_state_icon(
                    IconName::CircleUser,
                    theme::muted(),
                    theme::panel_soft(),
                ))
                .child(
                    div()
                        .mt(px(18.))
                        .text_size(px(18.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(theme::text())
                        .child(i18n::t("Sign in to see Moments")),
                );
            return moments_state_shell(card.into_any_element(), layout);
        }

        self.ensure_moment_assets(cx);

        let items = self.moments.items.clone();
        let loading = self.moments.loading;
        let more_loading = self.moments.more_loading;
        let error = self.moments.error.clone();
        let error_is_append = self.moments.error_is_append;
        let cursor = self.moments.cursor.clone();
        let loaded = self.moments.loaded;

        if items.is_empty() {
            if let Some(error) = error {
                let card = moments_state_card(compact)
                    .child(moments_state_icon(
                        IconName::CircleAlert,
                        theme::danger_text(),
                        theme::with_alpha(0xf87171, 0.12),
                    ))
                    .child(
                        div()
                            .mt(px(18.))
                            .text_size(px(18.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(theme::text())
                            .child(i18n::t("Could not load Moments")),
                    )
                    .child(
                        div()
                            .mt(px(7.))
                            .max_w(px(390.))
                            .text_center()
                            .text_size(px(13.))
                            .line_height(relative(1.6))
                            .text_color(theme::muted())
                            .child(error),
                    )
                    .child(
                        div().mt(px(20.)).child(
                            Button::new("moments-retry")
                                .label(i18n::t("Retry"))
                                .icon(IconName::RefreshCw)
                                .outline()
                                .rounded(px(10.))
                                .bg(theme::panel())
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.load_moments(false, cx)),
                                ),
                        ),
                    );
                return moments_state_shell(card.into_any_element(), layout);
            }
            if loading || !loaded {
                let card = moments_state_card(compact)
                    .child(
                        div()
                            .size(px(72.0))
                            .flex_shrink_0()
                            .rounded(px(22.0))
                            .border_1()
                            .border_color(theme::border())
                            .bg(theme::panel_soft())
                            .shadow_xs()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(Spinner::new().large().color(theme::muted())),
                    )
                    .child(
                        div()
                            .mt(px(18.))
                            .text_size(px(18.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(theme::text())
                            .child(i18n::t("Loading Moments…")),
                    );
                return moments_state_shell(card.into_any_element(), layout);
            }
            let card = moments_state_card(compact)
                .child(moments_empty_illustration())
                .child(
                    div()
                        .mt(px(14.))
                        .text_size(px(20.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(theme::text())
                        .child(i18n::t("No Moments yet")),
                )
                .child(
                    div()
                        .mt(px(7.))
                        .max_w(px(420.))
                        .text_center()
                        .text_size(px(13.))
                        .line_height(relative(1.6))
                        .text_color(theme::muted())
                        .child(i18n::t(
                            "Posts stored in this account's WeChat profile will appear here.",
                        )),
                )
                .child(
                    div().mt(px(20.)).child(
                        Button::new("moments-empty-refresh")
                            .label(i18n::t("Refresh Moments"))
                            .icon(IconName::RefreshCw)
                            .primary()
                            .rounded(px(10.))
                            .h(px(38.0))
                            .on_click(cx.listener(|this, _, _, cx| this.refresh_moments(cx))),
                    ),
                );
            return moments_state_shell(card.into_any_element(), layout);
        }

        let mut list = v_flex().w_full().gap(px(layout.card_gap));
        for post in &items {
            list = list.child(self.render_moment_post(post, layout, cx));
        }
        if let Some(error) = error {
            list = list.child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(8.))
                    .px(px(13.))
                    .py(px(10.))
                    .rounded(px(12.))
                    .border_1()
                    .border_color(theme::with_alpha(0xf87171, 0.24))
                    .bg(theme::with_alpha(0xf87171, 0.08))
                    .child(
                        Icon::new(IconName::CircleAlert)
                            .size(px(15.))
                            .text_color(theme::danger_text()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_size(px(12.5))
                            .line_height(relative(1.45))
                            .text_color(theme::danger_text())
                            .child(error),
                    )
                    .child(
                        Button::new("moments-inline-retry")
                            .label(i18n::t("Retry"))
                            .outline()
                            .xsmall()
                            .rounded(px(9.))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.load_moments(error_is_append, cx)
                            })),
                    ),
            );
        } else if cursor.is_some() {
            list = list.child(
                h_flex().w_full().justify_center().pt(px(2.)).child(
                    Button::new("moments-load-more")
                        .label(if more_loading {
                            i18n::t("Loading…")
                        } else {
                            i18n::t("Load more")
                        })
                        .outline()
                        .rounded(px(10.))
                        .border_color(theme::border())
                        .bg(theme::panel_elevated())
                        .disabled(more_loading)
                        .on_click(cx.listener(|this, _, _, cx| this.load_moments(true, cx))),
                ),
            );
        } else {
            list = list.child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_center()
                    .gap(px(10.))
                    .pt(px(8.))
                    .child(div().w(px(34.)).h(px(1.)).bg(theme::border()))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(theme::muted_soft())
                            .child(i18n::t("You've reached the end")),
                    )
                    .child(div().w(px(34.)).h(px(1.)).bg(theme::border())),
            );
        }
        render_moments_scroll(list.into_any_element(), layout)
    }

    fn render_moment_post(
        &self,
        post: &Moment,
        layout: MomentsLayout,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let own_username = self
            .state
            .account_summary
            .as_ref()
            .and_then(|account| account.own_username.as_deref());
        let own_alias = self
            .state
            .account_summary
            .as_ref()
            .and_then(|account| account.alias.as_deref());
        let author_name = moment_author_name(post, own_username, own_alias);
        let name_color = moment_name_color();
        let time_text = format_moment_time(post.created_at, now_millis());
        let has_time = !time_text.is_empty();
        let location_text = post
            .location
            .as_ref()
            .map(format_moment_location)
            .filter(|text| !text.is_empty());
        let text = post.text.trim();
        let long_copy = should_collapse_moment_copy(text);
        let expanded = self.moments.expanded.contains(&post.id);
        let displayed_text = if long_copy && !expanded {
            moment_copy_preview(text)
        } else {
            text.to_owned()
        };
        let has_text = !displayed_text.is_empty();
        let share = post.share.as_ref().filter(|_| post.media.is_empty());
        let toggled_id = post.id.clone();
        let has_meta = has_time || location_text.is_some();

        let meta = h_flex()
            .w_full()
            .min_w(px(0.))
            .items_center()
            .gap(px(6.))
            .text_size(px(11.5))
            .text_color(theme::muted_soft())
            .when(has_time, |this| {
                this.child(div().flex_shrink_0().child(time_text))
            })
            .when_some(location_text, |this, location| {
                this.when(has_time, |this| {
                    this.child(div().flex_shrink_0().child("·"))
                })
                .child(
                    Icon::new(IconName::MapPin)
                        .size(px(12.))
                        .flex_shrink_0()
                        .text_color(theme::muted_soft()),
                )
                .child(div().min_w(px(0.)).truncate().child(location))
            });

        let content_header = v_flex()
            .w_full()
            .min_w(px(0.))
            .gap(px(3.))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(8.))
                    .min_w(px(0.))
                    .child(
                        div()
                            .min_w(px(0.))
                            .truncate()
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(name_color)
                            .child(author_name.clone()),
                    )
                    .when(post.pinned, |this| {
                        this.child(
                            h_flex()
                                .flex_shrink_0()
                                .items_center()
                                .gap(px(4.))
                                .px(px(7.))
                                .py(px(2.))
                                .rounded_full()
                                .bg(theme::accent_soft())
                                .text_size(px(10.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme::accent())
                                .child(Icon::new(IconName::Pin).size(px(11.)))
                                .child(i18n::t("Pinned")),
                        )
                    }),
            )
            .when(has_meta, |this| this.child(meta));

        let content = v_flex()
            .flex_1()
            .min_w(px(0.))
            .gap(px(11.))
            .child(content_header)
            .when(has_text, |this| {
                this.child(
                    v_flex()
                        .w_full()
                        .gap(px(4.))
                        .child(
                            div()
                                .w_full()
                                .text_size(px(if layout.compact { 14.5 } else { 15.0 }))
                                .line_height(relative(1.65))
                                .text_color(theme::text())
                                .child(displayed_text),
                        )
                        .when(long_copy, |this| {
                            this.child(
                                div()
                                    .id(SharedString::from(format!(
                                        "moment-copy-toggle-{}",
                                        post.id
                                    )))
                                    .cursor_pointer()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(name_color)
                                    .hover(|style| style.text_color(theme::accent()))
                                    .child(if expanded {
                                        i18n::t("Show less")
                                    } else {
                                        i18n::t("Show more")
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.toggle_moment_expanded(toggled_id.clone(), cx)
                                    })),
                            )
                        }),
                )
            })
            .when(!post.media.is_empty(), |this| {
                this.child(self.render_moment_media(post))
            })
            .when_some(share, |this, share| {
                this.child(self.render_moment_share(share))
            })
            .when(
                !post.likes.is_empty() || !post.comments.is_empty(),
                |this| this.child(self.render_moment_engagement(post)),
            );

        h_flex()
            .id(SharedString::from(format!("moment-card-{}", post.id)))
            .w_full()
            .items_start()
            .gap(px(if layout.compact { 12.0 } else { 14.0 }))
            .p(px(layout.card_padding))
            .rounded(px(16.))
            .border_1()
            .border_color(theme::border())
            .bg(theme::panel_elevated())
            .shadow_sm()
            .child(self.render_moment_avatar(
                Some(post.author.as_str()),
                &author_name,
                layout.avatar_size,
            ))
            .child(content)
            .into_any_element()
    }

    fn render_moment_avatar(&self, username: Option<&str>, name: &str, size: f32) -> AnyElement {
        let avatar = div()
            .size(px(size))
            .flex_shrink_0()
            .rounded(px(avatar_radius(size)))
            .overflow_hidden();
        if let Some(image) = username
            .and_then(|username| self.moments.avatars.get(username))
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
                .text_size(px((size * 0.36).max(13.)))
                .font_weight(FontWeight::SEMIBOLD)
                .child(initials_of(name))
                .into_any_element()
        }
    }

    fn render_moment_engagement(&self, post: &Moment) -> AnyElement {
        let own_username = self
            .state
            .account_summary
            .as_ref()
            .and_then(|account| account.own_username.as_deref());
        let own_alias = self
            .state
            .account_summary
            .as_ref()
            .and_then(|account| account.alias.as_deref());
        let name_color = moment_name_color();
        let likes_text = format_likes_summary(&post.likes, own_username, own_alias);
        let mut panel = v_flex()
            .w_full()
            .rounded(px(12.))
            .border_1()
            .border_color(theme::border())
            .bg(theme::panel())
            .px(px(12.))
            .py(px(10.))
            .gap(px(8.));
        if !post.likes.is_empty() {
            panel = panel.child(
                h_flex()
                    .w_full()
                    .items_start()
                    .gap(px(6.))
                    .child(
                        Icon::new(IconName::Heart)
                            .size(px(13.))
                            .mt(px(2.))
                            .text_color(name_color),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_size(px(13.))
                            .line_height(relative(1.45))
                            .text_color(name_color)
                            .child(likes_text),
                    ),
            );
        }
        if !post.likes.is_empty() && !post.comments.is_empty() {
            panel = panel.child(div().w_full().h(px(1.)).bg(theme::border()));
        }
        if !post.comments.is_empty() {
            panel = panel.child(
                v_flex()
                    .w_full()
                    .gap(px(6.))
                    .children(post.comments.iter().map(|comment| {
                        div()
                            .w_full()
                            .text_size(px(13.))
                            .line_height(relative(1.45))
                            .text_color(theme::text_soft())
                            .child(moment_comment_text(
                                comment,
                                &post.comments,
                                own_username,
                                own_alias,
                            ))
                    })),
            );
        }
        panel.into_any_element()
    }

    fn render_moment_share(&self, share: &MomentShare) -> AnyElement {
        let title = share.title.trim().to_owned();
        let source = non_empty(share.source.as_deref()).map(str::to_owned);
        let subtitle = non_empty(share.subtitle.as_deref()).map(str::to_owned);
        let mut card = v_flex()
            .w_full()
            .max_w(px(500.))
            .gap(px(6.))
            .rounded(px(12.))
            .border_1()
            .border_color(theme::border())
            .bg(theme::panel())
            .px(px(14.))
            .py(px(12.))
            .child(
                div()
                    .self_start()
                    .px(px(8.))
                    .py(px(2.))
                    .rounded_full()
                    .bg(theme::accent_soft())
                    .text_size(px(10.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::accent())
                    .child(share_kind_label(&share.kind)),
            );
        if !title.is_empty() {
            card = card.child(
                div()
                    .w_full()
                    .text_size(px(14.5))
                    .font_weight(FontWeight::MEDIUM)
                    .line_height(relative(1.45))
                    .text_color(theme::text())
                    .child(title),
            );
        }
        if let Some(source) = source {
            card = card.child(
                div()
                    .w_full()
                    .truncate()
                    .text_size(px(12.))
                    .text_color(theme::muted())
                    .child(source),
            );
        }
        if let Some(subtitle) = subtitle {
            card = card.child(
                div()
                    .w_full()
                    .text_size(px(12.))
                    .line_height(relative(1.45))
                    .text_color(theme::muted())
                    .child(subtitle),
            );
        }
        card.into_any_element()
    }

    fn render_moment_media(&self, post: &Moment) -> AnyElement {
        let total = post.media.len();
        let shown: Vec<&MomentMediaItem> = post.media.iter().take(9).collect();
        match shown.len() {
            0 => div().into_any_element(),
            1 => self.render_single_moment_media(post, shown[0]),
            2 => self.render_moment_media_row(post, &shown, 4.0 / 3.0, 0, total, 2),
            3 => self.render_moment_media_row(post, &shown, 1.0, 0, total, 3),
            4 => v_flex()
                .w_full()
                .gap(px(6.))
                .child(self.render_moment_media_row(post, &shown[0..2], 4.0 / 3.0, 0, total, 2))
                .child(self.render_moment_media_row(post, &shown[2..4], 4.0 / 3.0, 2, total, 2))
                .into_any_element(),
            _ => {
                let mut rows = v_flex().w_full().gap(px(6.));
                for (row_index, chunk) in shown.chunks(3).enumerate() {
                    rows = rows.child(self.render_moment_media_row(
                        post,
                        chunk,
                        1.0,
                        row_index * 3,
                        total,
                        3,
                    ));
                }
                rows.into_any_element()
            }
        }
    }

    fn render_moment_media_row(
        &self,
        post: &Moment,
        items: &[&MomentMediaItem],
        ratio: f32,
        offset: usize,
        total: usize,
        columns: usize,
    ) -> AnyElement {
        let mut row = div().grid().grid_cols(columns as u16).w_full().gap(px(6.));
        for (position, item) in items.iter().enumerate() {
            let visible_index = offset + position;
            let overflow = if total > 9 && visible_index == 8 {
                total - 9
            } else {
                0
            };
            row = row.child(
                div()
                    .w_full()
                    .aspect_ratio(ratio)
                    .child(self.render_moment_media_tile(post, item, 10., overflow)),
            );
        }
        row.into_any_element()
    }

    fn render_single_moment_media(&self, post: &Moment, item: &MomentMediaItem) -> AnyElement {
        let layout = single_media_layout(item);
        let mut frame = div()
            .relative()
            .aspect_ratio(layout.ratio)
            .rounded(px(12.))
            .overflow_hidden();
        frame = if let Some(width) = layout.width {
            frame.w(px(width)).max_w(relative(1.0))
        } else {
            frame.w_full().max_w(px(layout.max_width))
        };
        frame
            .child(self.render_moment_media_tile(post, item, 12., 0))
            .into_any_element()
    }

    fn render_moment_media_tile(
        &self,
        post: &Moment,
        item: &MomentMediaItem,
        radius: f32,
        overflow: usize,
    ) -> AnyElement {
        let key = moment_media_key(post, item);
        let is_video = item.kind == "video";
        let mut tile = div()
            .id(SharedString::from(format!(
                "moment-media-{}-{}",
                post.id, item.index
            )))
            .relative()
            .size_full()
            .overflow_hidden()
            .rounded(px(radius))
            .bg(theme::panel_soft());
        if let Some(image) = self.moments.media_images.get(&key).cloned() {
            tile = tile.child(
                img(image)
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .object_fit(ObjectFit::Cover),
            );
        } else if self.moments.media_errors.contains(&key) {
            tile = tile.child(
                v_flex()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .items_center()
                    .justify_center()
                    .gap(px(4.))
                    .child(
                        Icon::new(IconName::Image)
                            .size(px(18.))
                            .text_color(theme::muted_soft()),
                    )
                    .child(
                        div()
                            .px(px(4.))
                            .text_center()
                            .text_size(px(11.))
                            .text_color(theme::muted())
                            .child(i18n::t("Media unavailable")),
                    ),
            );
        } else {
            tile = tile.child(
                h_flex()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .items_center()
                    .justify_center()
                    .child(Spinner::new().small().color(theme::muted_soft())),
            );
        }
        if is_video {
            let duration = format_moment_duration(item.duration_seconds);
            tile = tile
                .tooltip(text_tooltip(i18n::t("Video preview")))
                .child(
                    h_flex()
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .size(px(38.))
                                .rounded_full()
                                .bg(theme::with_alpha(0x000000, 0.42))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    Icon::new(IconName::Play)
                                        .size(px(18.))
                                        .text_color(theme::white()),
                                ),
                        ),
                )
                .when(!duration.is_empty(), |this| {
                    this.child(
                        div()
                            .absolute()
                            .right(px(6.))
                            .bottom(px(6.))
                            .px(px(6.))
                            .py(px(2.))
                            .rounded(px(6.))
                            .bg(theme::with_alpha(0x000000, 0.55))
                            .text_size(px(10.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::white())
                            .child(duration),
                    )
                });
        }
        if overflow > 0 {
            tile = tile.child(
                h_flex()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .items_center()
                    .justify_center()
                    .bg(theme::with_alpha(0x000000, 0.5))
                    .child(
                        div()
                            .text_size(px(24.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::white())
                            .child(format!("+{overflow}")),
                    ),
            );
        }
        tile.into_any_element()
    }
}

fn render_moments_scroll(column: AnyElement, layout: MomentsLayout) -> AnyElement {
    div()
        .id("moments-scroll")
        .flex_1()
        .min_h(px(0.))
        .w_full()
        .overflow_y_scrollbar()
        .child(
            v_flex().w_full().items_center().child(
                v_flex()
                    .w_full()
                    .max_w(px(MOMENTS_COLUMN_WIDTH))
                    .px(px(layout.horizontal_padding))
                    .pt(px(layout.feed_padding_top))
                    .pb(px(52.))
                    .child(column),
            ),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{
        MOMENT_COPY_COLLAPSE_CHARS, MOMENT_COPY_COLLAPSE_LINES, Moment, MomentComment, MomentLike,
        MomentLocation, MomentMediaItem, MomentsLayout, format_likes_summary,
        format_moment_duration, format_moment_location, format_moment_time, merge_moments,
        moment_author_name, moment_comment_text, moment_copy_preview, moments_error_message,
        share_kind_label, should_collapse_moment_copy, single_media_layout,
    };
    use crate::i18n;
    use crate::i18n::Locale;
    use crate::trf;
    use wechat_hub_client::client::HubApiError;
    use wechat_hub_client::support::store::local_clock;

    fn sample_moment(id: &str, author: &str) -> Moment {
        Moment {
            id: id.to_owned(),
            author: author.to_owned(),
            ..Default::default()
        }
    }

    #[test]
    fn layout_switches_to_compact_spacing_and_cards() {
        let narrow = MomentsLayout::for_workspace(580.0);
        assert!(narrow.compact);
        assert_eq!(narrow.horizontal_padding, 16.0);
        assert_eq!(narrow.card_padding, 15.0);
        assert_eq!(narrow.card_gap, 10.0);
        assert_eq!(narrow.avatar_size, 38.0);

        let wide = MomentsLayout::for_workspace(1200.0);
        assert!(!wide.compact);
        assert_eq!(wide.horizontal_padding, 24.0);
        assert_eq!(wide.feed_padding_top, 24.0);
        assert_eq!(wide.card_padding, 20.0);
        assert_eq!(wide.card_gap, 14.0);
        assert_eq!(wide.avatar_size, 42.0);
    }

    #[test]
    fn merging_pages_deduplicates_and_keeps_order() {
        let previous = vec![sample_moment("30", "alice"), sample_moment("20", "bob")];
        let mut updated = sample_moment("20", "bob");
        updated.text = "edited".into();
        let next = vec![updated, sample_moment("10", "carol")];
        let merged = merge_moments(previous, next);
        let ids: Vec<&str> = merged.iter().map(|post| post.id.as_str()).collect();
        assert_eq!(ids, ["30", "20", "10"]);
        assert_eq!(merged[1].text, "edited");
    }

    fn local_noon() -> i64 {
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
    fn relative_times_cover_minutes_hours_days_and_dates() {
        let now_ms = local_noon();
        let now_seconds = now_ms / 1000;
        assert_eq!(
            format_moment_time(now_seconds - 20, now_ms),
            i18n::t("Just now")
        );
        assert_eq!(
            format_moment_time(now_seconds - 5 * 60, now_ms),
            trf!("{} minutes ago", 5)
        );
        assert_eq!(
            format_moment_time(now_seconds - 2 * 3600, now_ms),
            trf!("{} hours ago", 2)
        );
        assert_eq!(
            format_moment_time(now_seconds - 26 * 3600, now_ms),
            i18n::t("Yesterday")
        );
        assert_eq!(
            format_moment_time(now_seconds - 3 * 86_400, now_ms),
            trf!("{} days ago", 3)
        );
        let old_seconds = now_seconds - 400 * 86_400;
        let (year, month, day, _, _) = local_clock(old_seconds * 1000);
        let (now_year, _, _, _, _) = local_clock(now_ms);
        let expected = if year == now_year {
            format!("{month}/{day}")
        } else {
            format!("{year}/{month}/{day}")
        };
        assert_eq!(format_moment_time(old_seconds, now_ms), expected);
        assert_eq!(format_moment_time(0, now_ms), "");
    }

    #[test]
    fn long_copy_collapses_by_characters_and_lines() {
        assert!(!should_collapse_moment_copy("short post"));
        let long_line = "字".repeat(MOMENT_COPY_COLLAPSE_CHARS + 1);
        assert!(should_collapse_moment_copy(&long_line));
        let preview = moment_copy_preview(&long_line);
        assert_eq!(preview.chars().count(), MOMENT_COPY_COLLAPSE_CHARS + 1);
        assert!(preview.ends_with('…'));

        let many_lines = "line\n".repeat(8);
        assert!(should_collapse_moment_copy(&many_lines));
        let preview = moment_copy_preview(&many_lines);
        assert_eq!(preview.lines().count(), MOMENT_COPY_COLLAPSE_LINES);
        assert!(preview.ends_with('…'));
    }

    #[test]
    fn durations_locations_and_share_labels_format_readably() {
        assert_eq!(format_moment_duration(Some(35.4)), "0:35");
        assert_eq!(format_moment_duration(Some(96.0)), "1:36");
        assert_eq!(format_moment_duration(Some(0.0)), "");
        assert_eq!(format_moment_duration(None), "");

        let location = MomentLocation {
            name: Some("  West Lake  ".into()),
            city: Some("Hangzhou".into()),
            address: None,
            ..Default::default()
        };
        assert_eq!(format_moment_location(&location), "West Lake");
        let city_only = MomentLocation {
            city: Some("Hangzhou".into()),
            ..Default::default()
        };
        assert_eq!(format_moment_location(&city_only), "Hangzhou");
        assert_eq!(share_kind_label("article"), i18n::t("Article"));
        assert_eq!(share_kind_label("unknown"), i18n::t("Shared"));
    }

    #[test]
    fn comments_show_reply_targets_and_media_placeholders() {
        let comments = vec![
            MomentComment {
                id: "1".into(),
                user: "wxid_alice".into(),
                name: Some("Alice".into()),
                text: "hello".into(),
                ..Default::default()
            },
            MomentComment {
                id: "2".into(),
                user: "wxid_bob".into(),
                name: Some("Bob".into()),
                text: String::new(),
                image_count: 2,
                ..Default::default()
            },
            MomentComment {
                id: "3".into(),
                user: "wxid_carol".into(),
                name: Some("Carol".into()),
                text: "replying".into(),
                reply_to: Some(wechat_hub_client::models::MomentReplyTo {
                    id: "1".into(),
                    user: "wxid_alice".into(),
                }),
                ..Default::default()
            },
        ];
        assert_eq!(
            moment_comment_text(&comments[0], &comments, None, None),
            trf!("{}: {}", "Alice", "hello")
        );
        assert_eq!(
            moment_comment_text(&comments[1], &comments, None, None),
            trf!("{}: {}", "Bob", i18n::t("[Image]"))
        );
        assert_eq!(
            moment_comment_text(&comments[2], &comments, None, None),
            trf!("{} replied to {}: {}", "Carol", "Alice", "replying")
        );
    }

    #[test]
    fn likes_summary_uses_names_and_caps_long_lists() {
        let likes: Vec<MomentLike> = (0..10)
            .map(|index| MomentLike {
                user: format!("wxid_{index}"),
                name: Some(format!("User {index}")),
                at: 0,
            })
            .collect();
        let separator = if i18n::locale() == Locale::Zh {
            "、"
        } else {
            ", "
        };
        let short = &likes[..2];
        assert_eq!(
            format_likes_summary(short, None, None),
            ["User 0", "User 1"].join(separator)
        );
        let long = format_likes_summary(&likes, None, None);
        assert!(long.ends_with(&trf!("{} and {} others", "User 7", 2)));
        assert!(!long.contains("User 9"));
        assert_eq!(format_likes_summary(&[], None, None), "");
    }

    #[test]
    fn own_alias_replaces_missing_names() {
        let post = sample_moment("7", "wxid_me");
        assert_eq!(
            moment_author_name(&post, Some("wxid_me"), Some("My Alias")),
            "My Alias"
        );
        assert_eq!(
            moment_author_name(&post, Some("wxid_other"), Some("My Alias")),
            "wxid_me"
        );
        let named = Moment {
            author_name: Some("Nickname".into()),
            ..sample_moment("8", "wxid_me")
        };
        assert_eq!(
            moment_author_name(&named, Some("wxid_me"), Some("My Alias")),
            "Nickname"
        );
    }

    #[test]
    fn single_media_layout_keeps_portraits_narrow_and_caps_ratio() {
        let portrait = MomentMediaItem {
            index: 0,
            kind: "image".into(),
            width: Some(1080),
            height: Some(2400),
            ..Default::default()
        };
        let layout = single_media_layout(&portrait);
        assert_eq!(layout.width, Some(248.0));
        assert_eq!(layout.ratio, 0.6);

        let landscape = MomentMediaItem {
            index: 0,
            kind: "image".into(),
            width: Some(4000),
            height: Some(1000),
            ..Default::default()
        };
        let layout = single_media_layout(&landscape);
        assert_eq!(layout.width, None);
        assert_eq!(layout.ratio, 2.1);

        let video = MomentMediaItem {
            index: 0,
            kind: "video".into(),
            width: Some(1080),
            height: Some(1920),
            ..Default::default()
        };
        let layout = single_media_layout(&video);
        assert_eq!(layout.ratio, 16.0 / 9.0);
        assert_eq!(layout.width, None);
    }

    #[test]
    fn profile_errors_map_to_readable_copy() {
        let profile_error = anyhow::Error::new(HubApiError {
            status: 409,
            code: Some("profile_keys_missing".into()),
            detail: "profile_keys_missing".into(),
        });
        assert_eq!(
            moments_error_message(&profile_error),
            i18n::t("No WeChat profile is available for this account yet.")
        );
        let forbidden = anyhow::Error::new(HubApiError {
            status: 403,
            code: Some("forbidden".into()),
            detail: "forbidden".into(),
        });
        assert_eq!(
            moments_error_message(&forbidden),
            i18n::t("This connection cannot read Moments.")
        );
    }
}
