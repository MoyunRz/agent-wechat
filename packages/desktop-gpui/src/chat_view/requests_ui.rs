//! Friend-request inbox: received and sent request conversations with server
//! search, paging, history and verified accept/delete actions.

use super::*;
use std::collections::HashMap;
use wechat_hub_client::client::HubApiError;
use wechat_hub_client::models::{ContactPrivacySettings, ContactRequest};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum RequestFilter {
    #[default]
    All,
    Incoming,
    Outgoing,
}

impl RequestFilter {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Incoming => "incoming",
            Self::Outgoing => "outgoing",
        }
    }

    pub(super) fn direction(self) -> Option<&'static str> {
        match self {
            Self::All => None,
            Self::Incoming => Some("incoming"),
            Self::Outgoing => Some("outgoing"),
        }
    }

    pub(super) fn label(self) -> String {
        match self {
            Self::All => i18n::t("All"),
            Self::Incoming => i18n::t("Received"),
            Self::Outgoing => i18n::t("Sent"),
        }
    }
}

pub(super) struct RequestsState {
    pub filter: RequestFilter,
    pub search_seq: u64,
    pub items: Vec<ContactRequest>,
    pub pending_count: u64,
    pub cursor: Option<String>,
    pub loading: bool,
    pub more_loading: bool,
    pub error: Option<String>,
    pub detail: Option<ContactRequest>,
    pub busy_id: Option<String>,
    pub action_error: Option<String>,
    pub privacy: ContactPrivacySettings,
    pub seq: u64,
}

impl Default for RequestsState {
    fn default() -> Self {
        Self {
            filter: RequestFilter::All,
            search_seq: 0,
            items: Vec::new(),
            pending_count: 0,
            cursor: None,
            loading: false,
            more_loading: false,
            error: None,
            detail: None,
            busy_id: None,
            action_error: None,
            privacy: ContactPrivacySettings::default(),
            seq: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RequestAction {
    Accept,
    Delete,
}

fn merge_requests(previous: Vec<ContactRequest>, next: Vec<ContactRequest>) -> Vec<ContactRequest> {
    let mut merged: Vec<ContactRequest> = Vec::with_capacity(previous.len() + next.len());
    let mut index_by_id: HashMap<String, usize> = HashMap::new();
    for item in previous {
        index_by_id.insert(item.id.clone(), merged.len());
        merged.push(item);
    }
    for item in next {
        if let Some(index) = index_by_id.get(&item.id).copied() {
            merged[index] = item;
        } else {
            index_by_id.insert(item.id.clone(), merged.len());
            merged.push(item);
        }
    }
    merged
}

impl ChatView {
    pub(super) fn requests_view_activated(&mut self, cx: &mut Context<Self>) {
        self.load_contact_requests(false, cx);
    }

    pub(super) fn set_requests_filter(&mut self, filter: RequestFilter, cx: &mut Context<Self>) {
        if self.requests.filter == filter {
            return;
        }
        self.requests.filter = filter;
        self.requests.detail = None;
        self.load_contact_requests(false, cx);
        cx.notify();
    }

    pub(super) fn requests_search_changed(&mut self, cx: &mut Context<Self>) {
        self.requests.search_seq = self.requests.search_seq.wrapping_add(1);
        let seq = self.requests.search_seq;
        cx.spawn(async move |this, cx| {
            smol::Timer::after(Duration::from_millis(300)).await;
            let _ = this.update(cx, |this, cx| {
                if this.requests.search_seq == seq {
                    this.load_contact_requests(false, cx);
                }
            });
        })
        .detach();
    }

    pub(super) fn load_contact_requests(&mut self, append: bool, cx: &mut Context<Self>) {
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            return;
        };
        if !self.state.is_signed_in() {
            return;
        }
        if append && (self.requests.more_loading || self.requests.cursor.is_none()) {
            return;
        }
        let query = self
            .requests_search_input
            .read(cx)
            .value()
            .trim()
            .to_owned();
        let direction = self.requests.filter.direction();
        let cursor = if append {
            self.requests.cursor.clone()
        } else {
            None
        };
        self.requests.seq = self.requests.seq.wrapping_add(1);
        let seq = self.requests.seq;
        if append {
            self.requests.more_loading = true;
        } else {
            self.requests.loading = true;
        }
        let direction_str = direction.map(str::to_owned);
        let search_str = query.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    hub.list_contact_requests(
                        &account,
                        direction_str.as_deref(),
                        false,
                        (!search_str.is_empty()).then_some(search_str.as_str()),
                        100,
                        cursor.as_deref(),
                    )
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if seq != this.requests.seq {
                    return;
                }
                this.requests.loading = false;
                this.requests.more_loading = false;
                match result {
                    Ok(page) => {
                        let next = page.items;
                        if append {
                            let previous = std::mem::take(&mut this.requests.items);
                            this.requests.items = merge_requests(previous, next);
                        } else {
                            this.requests.items = next;
                        }
                        this.requests.pending_count = page.pending_incoming_count;
                        this.requests.cursor = page.next_cursor.filter(|cursor| !cursor.is_empty());
                        this.requests.error = None;
                        this.trace(serde_json::json!({
                            "event": "requests.list",
                            "count": this.requests.items.len(),
                            "pending": this.requests.pending_count,
                            "append": append,
                        }));
                    }
                    Err(error) => {
                        if !append {
                            this.requests.items.clear();
                        }
                        this.requests.error = Some(trf!(
                            "Could not read friend requests: {}",
                            user_error_detail(&error)
                        ));
                        this.trace(serde_json::json!({
                            "event": "requests.list.error",
                            "error": format!("{error:#}"),
                        }));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn open_request_detail(&mut self, item: ContactRequest, cx: &mut Context<Self>) {
        let id = item.id.clone();
        self.requests.detail = Some(item);
        self.requests.action_error = None;
        self.requests.privacy = ContactPrivacySettings::default();
        self.reload_request_detail(id, cx);
        cx.notify();
    }

    fn reload_request_detail(&mut self, id: String, cx: &mut Context<Self>) {
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let id_bg = id.clone();
            let result = cx
                .background_spawn(async move { hub.get_contact_request(&account, &id_bg) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Ok(fresh) = result {
                    if this
                        .requests
                        .detail
                        .as_ref()
                        .map(|detail| detail.id.as_str())
                        == Some(id.as_str())
                    {
                        this.requests.detail = Some(fresh);
                    }
                    if let Some(index) = this.requests.items.iter().position(|item| item.id == id)
                        && let Some(fresh) = this.requests.detail.clone()
                    {
                        this.requests.items[index] = fresh;
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn close_request_detail(&mut self, cx: &mut Context<Self>) {
        self.requests.detail = None;
        self.requests.action_error = None;
        cx.notify();
    }

    pub(super) fn toggle_request_action_privacy(&mut self, field: &str, cx: &mut Context<Self>) {
        match field {
            "chats_only" => {
                self.requests.privacy.chats_only = !self.requests.privacy.chats_only;
            }
            "hide_my_posts" => {
                self.requests.privacy.hide_my_posts = !self.requests.privacy.hide_my_posts;
            }
            "hide_their_posts" => {
                self.requests.privacy.hide_their_posts = !self.requests.privacy.hide_their_posts;
            }
            _ => {}
        }
        cx.notify();
    }

    pub(super) fn act_on_request(&mut self, action: RequestAction, cx: &mut Context<Self>) {
        if self.requests.busy_id.is_some() {
            return;
        }
        let Some(item) = self.requests.detail.clone() else {
            return;
        };
        if action == RequestAction::Accept && !item.actionable {
            return;
        }
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            return;
        };
        let id = item.id.clone();
        let version = item.version.clone();
        let privacy = self.requests.privacy.clone();
        self.requests.busy_id = Some(id.clone());
        self.requests.action_error = None;
        let action_name = match action {
            RequestAction::Accept => "accept",
            RequestAction::Delete => "delete",
        };
        self.trace(serde_json::json!({
            "event": "request.action.request",
            "id": id,
            "action": action_name,
        }));
        cx.spawn(async move |this, cx| {
            let id_bg = id.clone();
            let account_bg = account.clone();
            let version_bg = version.clone();
            let hub_bg = hub.clone();
            let result = cx
                .background_spawn(async move {
                    let operation = match action {
                        RequestAction::Accept => hub_bg.accept_contact_request(
                            &account_bg,
                            &id_bg,
                            &version_bg,
                            Some(&privacy),
                        )?,
                        RequestAction::Delete => {
                            hub_bg.delete_contact_request(&account_bg, &id_bg, &version_bg)?
                        }
                    };
                    Ok::<_, anyhow::Error>(tasks::wait_operation(
                        &hub_bg,
                        &account_bg,
                        operation,
                        Duration::from_millis(1500),
                        Duration::from_secs(120),
                        || false,
                    ))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.requests.busy_id = None;
                match result {
                    Ok(wait) if wait.terminal && wait.operation.state == "succeeded" => {
                        this.trace(serde_json::json!({
                            "event": "request.action.result",
                            "id": id,
                            "action": action_name,
                            "state": wait.operation.state,
                        }));
                        this.requests.detail = None;
                        this.requests.action_error = None;
                        this.load_contact_requests(false, cx);
                        this.load_contacts_directory(true, cx);
                    }
                    Ok(wait) if wait.operation.state == "needs_review" => {
                        // The request may have reached WeChat. Re-read the
                        // inbox and open item; never retry blindly.
                        this.requests.action_error =
                            Some(i18n::t("Outcome unknown. Refresh before trying again."));
                        this.trace(serde_json::json!({
                            "event": "request.action.needs_review",
                            "id": id,
                            "action": action_name,
                        }));
                        this.load_contact_requests(false, cx);
                        this.reload_request_detail(id, cx);
                        this.load_contacts_directory(true, cx);
                    }
                    Ok(wait) => {
                        let message = if wait.terminal {
                            i18n::t("The request action did not succeed. Try again later.")
                                .to_owned()
                        } else {
                            trf!(
                                "Request action did not finish ({})",
                                wait.detail.unwrap_or_else(|| "unknown".into())
                            )
                        };
                        this.requests.action_error = Some(message);
                        this.trace(serde_json::json!({
                            "event": "request.action.result",
                            "id": id,
                            "action": action_name,
                            "state": wait.operation.state,
                            "terminal": wait.terminal,
                        }));
                    }
                    Err(error) => {
                        let message = match error.downcast_ref::<HubApiError>() {
                            Some(api) if api.code.as_deref() == Some("stale_contact_request") => {
                                i18n::t("The request changed. Refresh and try again.").to_owned()
                            }
                            _ => trf!("Request action failed: {}", user_error_detail(&error)),
                        };
                        this.requests.action_error = Some(message);
                        this.trace(serde_json::json!({
                            "event": "request.action.error",
                            "id": id,
                            "action": action_name,
                            "error": format!("{error:#}"),
                        }));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn render_requests(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let search = self
            .requests_search_input
            .read(cx)
            .value()
            .trim()
            .to_owned();
        let loading = self.requests.loading;
        let more_loading = self.requests.more_loading;
        let error = self.requests.error.clone();
        let pending = self.requests.pending_count;
        let items = self.requests.items.clone();
        let cursor = self.requests.cursor.clone();

        let tabs = h_flex()
            .p(px(3.))
            .gap(px(3.))
            .rounded(px(12.))
            .bg(theme::panel_soft())
            .children(
                [
                    RequestFilter::All,
                    RequestFilter::Incoming,
                    RequestFilter::Outgoing,
                ]
                .into_iter()
                .map(|filter| {
                    let active = self.requests.filter == filter;
                    div()
                        .id(SharedString::from(format!(
                            "requests-tab-{}",
                            filter.as_str()
                        )))
                        .flex_1()
                        .h(px(30.))
                        .rounded(px(9.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .text_size(px(11.5))
                        .when(active, |this| {
                            this.bg(theme::accent()).text_color(theme::white())
                        })
                        .when(!active, |this| {
                            this.text_color(theme::muted())
                                .hover(|style| style.bg(theme::panel_hover()))
                        })
                        .child(filter.label())
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.set_requests_filter(filter, cx)),
                        )
                }),
            );

        let list_panel = div()
            .w(px(284.))
            .min_w(px(248.))
            .min_h(px(0.))
            .flex()
            .flex_col()
            .border_r_1()
            .border_color(theme::border())
            .bg(theme::panel())
            .child(
                v_flex()
                    .px(px(14.))
                    .pt(px(16.))
                    .pb(px(10.))
                    .gap(px(10.))
                    .child(
                        h_flex()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                h_flex()
                                    .items_baseline()
                                    .gap(px(8.))
                                    .child(
                                        div()
                                            .text_size(px(22.))
                                            .font_weight(FontWeight::BOLD)
                                            .child(i18n::t("Requests")),
                                    )
                                    .when(pending > 0, |this| {
                                        this.child(
                                            div()
                                                .px(px(7.))
                                                .py(px(1.))
                                                .rounded_full()
                                                .bg(theme::warning_alpha(0.14))
                                                .text_size(px(10.5))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(theme::warning_text())
                                                .child(trf!("{} pending", pending)),
                                        )
                                    }),
                            )
                            .child(
                                Button::new("requests-refresh")
                                    .icon(IconName::RefreshCw)
                                    .ghost()
                                    .size(px(30.))
                                    .rounded(px(9.))
                                    .tooltip(if loading { i18n::t("Loading…") } else { i18n::t("Refresh requests") })
                                    .text_color(theme::muted())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.load_contact_requests(false, cx)
                                    })),
                            ),
                    )
                    .child(tabs)
                    .child(
                        h_flex()
                            .px(px(10.))
                            .h(px(34.))
                            .gap(px(8.))
                            .rounded(px(10.))
                            .border_1()
                            .border_color(theme::border())
                            .bg(theme::panel_elevated())
                            .child(
                                Icon::new(IconName::Search)
                                    .size(px(15.))
                                    .text_color(theme::muted_soft()),
                            )
                            .child(
                                Input::new(&self.requests_search_input)
                                    .appearance(false)
                                    .bordered(false)
                                    .flex_1(),
                            ),
                    )
                    .when_some(error, |this, error| {
                        this.child(
                            h_flex()
                                .gap(px(8.))
                                .child(
                                    div()
                                        .flex_1()
                                        .text_size(px(11.5))
                                        .text_color(theme::danger_text())
                                        .child(error),
                                )
                                .child(
                                    Button::new("requests-retry")
                                        .label(i18n::t("Retry"))
                                        .outline()
                                        .xsmall()
                                        .rounded(px(8.))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.load_contact_requests(false, cx)
                                        })),
                                ),
                        )
                    }),
            )
            .child(
                div()
                    .id("requests-list")
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scrollbar()
                    .px(px(6.))
                    .pb(px(12.))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .when(loading && items.is_empty(), |this| {
                        this.child(
                            div()
                                .p(px(10.))
                                .text_size(px(12.))
                                .text_color(theme::muted())
                                .child(Label::new(i18n::t("Loading friend requests…"))),
                        )
                    })
                    .when(!loading && items.is_empty(), |this| {
                        this.child(
                            div()
                                .p(px(10.))
                                .text_size(px(12.))
                                .line_height(relative(1.6))
                                .text_color(theme::muted())
                                .child(if search.is_empty() {
                                    i18n::t("No friend requests yet. Received and sent requests appear here.")
                                } else {
                                    i18n::t("No matching friend requests.")
                                }),
                        )
                    })
                    .children(items.into_iter().map(|item| {
                        let item_for_open = item.clone();
                        let name = super::contacts_ui::request_name(&item);
                        let actionable = item.actionable;
                        h_flex()
                            .id(SharedString::from(format!("request-{}", item.id)))
                            .w_full()
                            .px(px(8.))
                            .py(px(8.))
                            .gap(px(10.))
                            .rounded(px(12.))
                            .cursor_pointer()
                            .hover(|style| style.bg(theme::panel_hover()))
                            .child(
                                div()
                                    .size(px(36.))
                                    .flex_shrink_0()
                                    .rounded(px(avatar_radius(36.)))
                                    .bg(theme::avatar_gradient(&name))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_color(theme::white())
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(initials_of(&name)),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .gap(px(2.))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(13.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(name),
                                    )
                                    .child(
                                        h_flex()
                                            .gap(px(6.))
                                            .min_w(px(0.))
                                            .child(
                                                div()
                                                    .truncate()
                                                    .text_size(px(11.5))
                                                    .text_color(theme::muted())
                                                    .child(if item.message.trim().is_empty() {
                                                        i18n::t("Requested to add you").to_owned()
                                                    } else {
                                                        item.message.clone()
                                                    }),
                                            )
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .text_size(px(10.5))
                                                    .text_color(theme::muted_soft())
                                                    .child(super::contacts_ui::format_request_time(
                                                        item.updated_at,
                                                    )),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .px(px(7.))
                                    .py(px(2.))
                                    .rounded_full()
                                    .border_1()
                                    .when(actionable, |this| {
                                        this.border_color(theme::accent_alpha(0.45))
                                            .bg(theme::accent_soft())
                                            .text_color(theme::text())
                                    })
                                    .when(!actionable, |this| {
                                        this.border_color(theme::border())
                                            .text_color(theme::muted())
                                    })
                                    .text_size(px(10.))
                                    .child(super::contacts_ui::request_status(&item)),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.open_request_detail(item_for_open.clone(), cx)
                            }))
                    }))
                    .when_some(cursor, |this, _cursor| {
                        this.child(
                            Button::new("requests-more")
                                .label(if more_loading {
                                    i18n::t("Loading…")
                                } else {
                                    i18n::t("Load more")
                                })
                                .outline()
                                .w_full()
                                .justify_center()
                                .rounded(px(10.))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.load_contact_requests(true, cx)
                                })),
                        )
                    }),
            );

        let detail_panel: AnyElement = if let Some(detail) = self.requests.detail.clone() {
            self.render_request_detail(&detail, cx).into_any_element()
        } else {
            v_flex()
                .flex_1()
                .min_w(px(0.))
                .items_center()
                .justify_center()
                .p(px(24.))
                .gap(px(8.))
                .child(
                    div()
                        .size(px(48.))
                        .rounded(px(15.))
                        .border_1()
                        .border_color(theme::border())
                        .bg(theme::panel_soft())
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            Icon::new(IconName::UserPlus)
                                .size(px(22.))
                                .text_color(theme::muted()),
                        ),
                )
                .child(
                    div()
                        .text_size(px(13.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::text_soft())
                        .child(i18n::t("Friend requests")),
                )
                .child(
                    div()
                        .max_w(px(360.))
                        .text_center()
                        .text_size(px(12.))
                        .line_height(relative(1.6))
                        .text_color(theme::muted())
                        .child(
                            i18n::t("Open a request to review its history, choose relationship privacy, and accept or delete it."),
                        ),
                )
                .into_any_element()
        };

        div()
            .flex_1()
            .min_h(px(0.))
            .flex()
            .flex_row()
            .child(list_panel)
            .child(detail_panel)
    }

    fn render_request_detail(
        &self,
        detail: &ContactRequest,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let colors = cx.theme().colors;
        let privacy = self.requests.privacy.clone();
        let busy = self.requests.busy_id.as_deref() == Some(detail.id.as_str());
        let actionable = detail.actionable && !busy;
        let chats_only_privacy = privacy.chats_only;
        let hide_my_posts_privacy = privacy.hide_my_posts;
        let hide_their_posts_privacy = privacy.hide_their_posts;
        let history = detail.history.clone();
        div()
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .overflow_y_scrollbar()
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                h_flex()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_xl()
                                    .child(Label::new(super::contacts_ui::request_name(detail))),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(colors.muted_foreground)
                                    .child(Label::new(detail.peer_id.clone())),
                            ),
                    )
                    .child(
                        Button::new("request-detail-close")
                            .label(i18n::t("Close"))
                            .on_click(cx.listener(|this, _, _, cx| this.close_request_detail(cx))),
                    ),
            )
            .child(
                div()
                    .p_3()
                    .rounded_md()
                    .border_1()
                    .border_color(colors.border)
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .text_color(colors.muted_foreground)
                            .child(Label::new(i18n::t("Direction"))),
                    )
                    .child(Label::new(super::contacts_ui::request_direction_label(detail)))
                    .when(!detail.message.trim().is_empty(), |this| {
                        this.child(
                            div()
                                .text_xs()
                                .text_color(colors.muted_foreground)
                                .child(Label::new(i18n::t("Message"))),
                        )
                        .child(Label::new(detail.message.clone()))
                    })
                    .child(
                        div()
                            .text_xs()
                            .text_color(colors.muted_foreground)
                            .child(Label::new(i18n::t("Time"))),
                    )
                    .child(Label::new(super::contacts_ui::format_request_time(
                        detail.updated_at,
                    )))
                    .child(
                        div()
                            .text_sm()
                            .text_color(if detail.actionable {
                                theme::success_text()
                            } else {
                                colors.muted_foreground
                            })
                            .child(Label::new(super::contacts_ui::request_status(detail))),
                    ),
            )
            .child(
                div()
                    .p_3()
                    .rounded_md()
                    .border_1()
                    .border_color(colors.border)
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .text_color(colors.muted_foreground)
                            .child(Label::new(
                                i18n::t("Relationship privacy shared when accepting"),
                            )),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new("request-privacy-all")
                                    .label(if !chats_only_privacy {
                                        i18n::t("• All visible")
                                    } else {
                                        i18n::t("All visible")
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if actionable {
                                            this.toggle_request_action_privacy("chats_only", cx)
                                        }
                                    })),
                            )
                            .child(
                                Button::new("request-privacy-chats")
                                    .label(if chats_only_privacy {
                                        i18n::t("• Chats only")
                                    } else {
                                        i18n::t("Chats only")
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if actionable {
                                            this.toggle_request_action_privacy("chats_only", cx)
                                        }
                                    })),
                            ),
                    )
                    .when(!chats_only_privacy, |this| {
                        this.child(
                            h_flex()
                                .gap_2()
                                .child(
                                    Button::new("request-privacy-hide-my")
                                        .label(if hide_my_posts_privacy {
                                            i18n::t("• Hide my Moments")
                                        } else {
                                            i18n::t("Hide my Moments")
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if actionable && !chats_only_privacy {
                                                this.toggle_request_action_privacy(
                                                    "hide_my_posts",
                                                    cx,
                                                )
                                            }
                                        })),
                                )
                                .child(
                                    Button::new("request-privacy-hide-theirs")
                                        .label(if hide_their_posts_privacy {
                                            i18n::t("• Hide their Moments")
                                        } else {
                                            i18n::t("Hide their Moments")
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if actionable && !chats_only_privacy {
                                                this.toggle_request_action_privacy(
                                                    "hide_their_posts",
                                                    cx,
                                                )
                                            }
                                        })),
                                ),
                        )
                    })
                    .when(!detail.actionable, |this| {
                        this.child(
                            div()
                                .text_xs()
                                .text_color(colors.muted_foreground)
                                .child(Label::new(
                                    i18n::t("Accept is available only for an actionable incoming request."),
                                )),
                        )
                    }),
            )
            .when(!history.is_empty(), |this| {
                this.child(
                    div()
                        .p_3()
                        .rounded_md()
                        .border_1()
                        .border_color(colors.border)
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(div().text_sm().child(Label::new(trf!("Request history · {}", history.len()))))
                        .children(history.into_iter().enumerate().map(|(index, entry)| {
                            div()
                                .id(SharedString::from(format!("request-history-{index}")))
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(colors.muted_foreground)
                                        .child(Label::new(format!(
                                            "{} · {}",
                                            super::contacts_ui::request_message_side(
                                                &entry.direction
                                            ),
                                            super::contacts_ui::format_request_time(
                                                entry.created_at
                                            ),
                                        ))),
                                )
                                .child(Label::new(entry.message))
                        })),
                )
            })
            .when_some(self.requests.action_error.clone(), |this, error| {
                this.child(
                    div()
                        .text_sm()
                        .text_color(theme::danger_text())
                        .child(Label::new(error)),
                )
            })
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("request-delete")
                            .label(if busy { i18n::t("Working…") } else { i18n::t("Delete") })
                            .on_click(cx.listener(|this, _, _, cx| {
                                if this.requests.busy_id.is_none() {
                                    this.act_on_request(RequestAction::Delete, cx)
                                }
                            })),
                    )
                    .child(
                        Button::new("request-accept")
                            .label(if busy { i18n::t("Working…") } else { i18n::t("Accept") })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if this.requests.busy_id.is_none() && actionable {
                                    this.act_on_request(RequestAction::Accept, cx)
                                }
                            })),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(colors.muted_foreground)
                            .child(Label::new(
                                i18n::t("Delete only removes the local request record; the other person is not notified."),
                            )),
                    ),
            )
    }
}
