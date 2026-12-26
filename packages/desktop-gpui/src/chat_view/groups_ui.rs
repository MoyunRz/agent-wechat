//! Group detail/member directory, mention picker, message quote and the
//! per-conversation search/details controls.

use super::*;
use wechat_hub_client::client::HubApiError;
use wechat_hub_client::models::{
    GroupDetail, GroupMember, GroupSummary, MentionOption, Message, TextMentions, Thread,
};

const MEMBER_PAGE_SIZE: u32 = 50;
const THREAD_SEARCH_LIMIT: usize = 50;

#[derive(Default)]
pub(super) struct GroupsState {
    pub details: HashMap<String, GroupDetail>,
    pub detail_inflight: HashSet<String>,
    pub members: HashMap<String, Vec<GroupMember>>,
    pub member_cursors: HashMap<String, Option<String>>,
    pub members_loading: HashSet<String>,
    pub members_error: Option<String>,
    pub member_seq: u64,
    pub member_search_results: Option<Vec<GroupMember>>,
    pub members_open: bool,
    pub mention_picker_open: bool,
    pub mention_search_seq: u64,
    pub mention_search_results: Vec<GroupMember>,
    pub mention_input_reset: bool,
    pub registered_mentions: Vec<MentionOption>,
    pub send_denied: bool,
    pub mention_all_denied: bool,
    pub reply_to: Option<Message>,
    pub thread_search_open: bool,
    pub thread_search_seq: u64,
    pub thread_search_results: Vec<Message>,
    pub thread_searching: bool,
    pub thread_search_done: bool,
    pub highlight_message: Option<String>,
    pub details_open: bool,
    pub group_list: Vec<GroupSummary>,
    pub group_list_error: Option<String>,
}

impl GroupsState {
    pub(super) fn clear_conversation_state(&mut self) {
        self.details.clear();
        self.detail_inflight.clear();
        self.members.clear();
        self.member_cursors.clear();
        self.members_loading.clear();
        self.members_error = None;
        self.member_search_results = None;
        self.members_open = false;
        self.mention_picker_open = false;
        self.mention_search_results.clear();
        self.registered_mentions.clear();
        self.send_denied = false;
        self.mention_all_denied = false;
        self.reply_to = None;
        self.thread_search_open = false;
        self.thread_search_results.clear();
        self.thread_searching = false;
        self.thread_search_done = false;
        self.highlight_message = None;
        self.details_open = false;
        self.group_list.clear();
        self.group_list_error = None;
    }
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

pub(super) fn member_name(member: &GroupMember) -> String {
    let first = non_empty(member.display_name.as_deref())
        .or_else(|| non_empty(member.mention_name.as_deref()))
        .or_else(|| non_empty(Some(member.username.as_str())));
    first.unwrap_or_default().to_owned()
}

pub(super) fn member_mention_label(member: &GroupMember) -> String {
    non_empty(member.mention_name.as_deref())
        .or_else(|| non_empty(member.display_name.as_deref()))
        .or_else(|| non_empty(Some(member.username.as_str())))
        .unwrap_or_default()
        .to_owned()
}

pub(super) fn member_secondary_identity(member: &GroupMember, primary: &str) -> String {
    let mut seen: HashSet<String> = HashSet::new();
    let primary = primary.trim();
    if !primary.is_empty() {
        seen.insert(primary.to_owned());
    }
    let mut parts = Vec::new();
    for value in [&member.room_display_name, &member.nickname, &member.alias] {
        let text = value.as_deref().map(str::trim).unwrap_or("");
        if text.is_empty() || !seen.insert(text.to_owned()) {
            continue;
        }
        parts.push(text.to_owned());
    }
    parts.join(" · ")
}

pub(super) fn is_self_member(member: &GroupMember, own_username: Option<&str>) -> bool {
    own_username.is_some_and(|own| {
        let own = own.trim();
        !own.is_empty() && (member.username == own || member.id == own)
    })
}

fn merge_members(existing: &mut Vec<GroupMember>, incoming: Vec<GroupMember>) {
    let known: HashSet<String> = existing.iter().map(|member| member.id.clone()).collect();
    for member in incoming {
        if member.id.is_empty() || known.contains(&member.id) {
            continue;
        }
        existing.push(member);
    }
}

impl ChatView {
    pub(super) fn active_thread(&self) -> Option<&Thread> {
        let id = self.state.selected_thread.as_deref()?;
        self.state.threads.iter().find(|thread| thread.id == id)
    }

    pub(super) fn active_thread_is_group(&self) -> bool {
        self.active_thread()
            .is_some_and(|thread| thread.kind == "group")
    }

    pub(super) fn ensure_group_context(&mut self, thread_id: &str, cx: &mut Context<Self>) {
        if !thread_id.ends_with("@chatroom") {
            return;
        }
        self.load_group_detail(thread_id, cx);
        self.ensure_group_members(thread_id, cx);
    }

    pub(super) fn load_group_detail(&mut self, thread_id: &str, cx: &mut Context<Self>) {
        if self.groups.details.contains_key(thread_id)
            || self.groups.detail_inflight.contains(thread_id)
        {
            return;
        }
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            return;
        };
        if !self.state.is_signed_in() {
            return;
        }
        self.groups.detail_inflight.insert(thread_id.to_owned());
        let room = thread_id.to_owned();
        cx.spawn(async move |this, cx| {
            let room_bg = room.clone();
            let result = cx
                .background_spawn(async move { hub.get_group(&account, &room_bg) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.groups.detail_inflight.remove(&room);
                if let Ok(detail) = result {
                    this.trace(serde_json::json!({
                        "event": "group.detail",
                        "room": room,
                        "canMentionAll": detail.can_mention_all,
                        "isInGroup": detail.is_in_group,
                    }));
                    this.groups.details.insert(room.clone(), detail);
                    if this.state.selected_thread.as_deref() == Some(room.as_str()) {
                        this.ensure_group_members(&room, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn ensure_group_members(&mut self, thread_id: &str, cx: &mut Context<Self>) {
        if !thread_id.ends_with("@chatroom")
            || self.groups.members.contains_key(thread_id)
            || self.groups.members_loading.contains(thread_id)
        {
            return;
        }
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            return;
        };
        if !self.state.is_signed_in() {
            return;
        }
        self.groups.members_loading.insert(thread_id.to_owned());
        let room = thread_id.to_owned();
        cx.spawn(async move |this, cx| {
            let room_bg = room.clone();
            let result = cx
                .background_spawn(async move {
                    hub.list_group_members(&account, &room_bg, MEMBER_PAGE_SIZE, None, "")
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.groups.members_loading.remove(&room);
                match result {
                    Ok(page) => {
                        let items: Vec<GroupMember> = page
                            .items
                            .into_iter()
                            .filter(|member| !member.id.is_empty())
                            .collect();
                        this.groups.members.insert(room.clone(), items);
                        this.groups
                            .member_cursors
                            .insert(room.clone(), page.next_cursor.filter(|c| !c.is_empty()));
                        this.groups.members_error = None;
                    }
                    Err(error) => {
                        this.groups.members_error = Some(trf!(
                            "Could not read group members: {}",
                            user_error_detail(&error)
                        ));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn load_more_group_members(&mut self, thread_id: &str, cx: &mut Context<Self>) {
        if self.groups.members_loading.contains(thread_id) {
            return;
        }
        let Some(cursor) = self.groups.member_cursors.get(thread_id).cloned().flatten() else {
            return;
        };
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            return;
        };
        self.groups.members_loading.insert(thread_id.to_owned());
        let room = thread_id.to_owned();
        cx.spawn(async move |this, cx| {
            let room_bg = room.clone();
            let result = cx
                .background_spawn(async move {
                    hub.list_group_members(&account, &room_bg, MEMBER_PAGE_SIZE, Some(&cursor), "")
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.groups.members_loading.remove(&room);
                match result {
                    Ok(page) => {
                        let incoming: Vec<GroupMember> = page
                            .items
                            .into_iter()
                            .filter(|member| !member.id.is_empty())
                            .collect();
                        let entry = this.groups.members.entry(room.clone()).or_default();
                        merge_members(entry, incoming);
                        this.groups
                            .member_cursors
                            .insert(room, page.next_cursor.filter(|c| !c.is_empty()));
                        this.groups.members_error = None;
                    }
                    Err(error) => {
                        this.groups.members_error = Some(trf!(
                            "Could not load more members: {}",
                            user_error_detail(&error)
                        ));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn member_search_changed(&mut self, cx: &mut Context<Self>) {
        self.groups.member_seq = self.groups.member_seq.wrapping_add(1);
        let seq = self.groups.member_seq;
        cx.spawn(async move |this, cx| {
            smol::Timer::after(Duration::from_millis(300)).await;
            let _ = this.update(cx, |this, cx| {
                if this.groups.member_seq != seq {
                    return;
                }
                this.search_group_members(cx);
            });
        })
        .detach();
    }

    pub(super) fn search_group_members(&mut self, cx: &mut Context<Self>) {
        let Some(thread_id) = self.state.selected_thread.clone() else {
            return;
        };
        let query = self
            .group_member_search_input
            .read(cx)
            .value()
            .trim()
            .to_owned();
        if query.is_empty() {
            self.groups.member_search_results = None;
            self.groups.members_error = None;
            self.ensure_group_members(&thread_id, cx);
            cx.notify();
            return;
        }
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            return;
        };
        let room = thread_id.clone();
        let seq = self.groups.member_seq;
        cx.spawn(async move |this, cx| {
            let query_bg = query.clone();
            let result = cx
                .background_spawn(async move {
                    hub.list_group_members(&account, &room, MEMBER_PAGE_SIZE, None, &query_bg)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.groups.member_seq != seq
                    || this.state.selected_thread.as_deref() != Some(thread_id.as_str())
                {
                    return;
                }
                match result {
                    Ok(page) => {
                        let items: Vec<GroupMember> = page
                            .items
                            .into_iter()
                            .filter(|member| !member.id.is_empty())
                            .collect();
                        this.trace(serde_json::json!({
                            "event": "group.members.search",
                            "room": thread_id,
                            "count": items.len(),
                        }));
                        this.groups.member_search_results = Some(items);
                        this.groups.members_error = None;
                    }
                    Err(error) => {
                        this.groups.members_error =
                            Some(trf!("Member search failed: {}", user_error_detail(&error)));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn mention_search_changed(&mut self, cx: &mut Context<Self>) {
        self.groups.mention_search_seq = self.groups.mention_search_seq.wrapping_add(1);
        let seq = self.groups.mention_search_seq;
        cx.spawn(async move |this, cx| {
            smol::Timer::after(Duration::from_millis(300)).await;
            let _ = this.update(cx, |this, cx| {
                if this.groups.mention_search_seq != seq {
                    return;
                }
                this.search_mentions(cx);
            });
        })
        .detach();
    }

    pub(super) fn search_mentions(&mut self, cx: &mut Context<Self>) {
        let Some(thread_id) = self.state.selected_thread.clone() else {
            return;
        };
        let query = self.mention_search_input.read(cx).value().trim().to_owned();
        if query.is_empty() {
            self.groups.mention_search_results.clear();
            cx.notify();
            return;
        }
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            return;
        };
        let room = thread_id.clone();
        let seq = self.groups.mention_search_seq;
        cx.spawn(async move |this, cx| {
            let query_bg = query.clone();
            let result = cx
                .background_spawn(async move {
                    hub.list_group_members(&account, &room, MEMBER_PAGE_SIZE, None, &query_bg)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.groups.mention_search_seq != seq
                    || this.state.selected_thread.as_deref() != Some(thread_id.as_str())
                {
                    return;
                }
                if let Ok(page) = result {
                    let items: Vec<GroupMember> = page
                        .items
                        .into_iter()
                        .filter(|member| !member.id.is_empty())
                        .collect();
                    this.groups.mention_search_results = items;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn member_mention_allowed(&self, thread_id: &str) -> bool {
        if !self.state.is_signed_in() || self.groups.send_denied {
            return false;
        }
        self.groups
            .details
            .get(thread_id)
            .and_then(|detail| detail.is_in_group)
            != Some(false)
    }

    pub(super) fn can_mention_all(&self, thread_id: &str) -> bool {
        if self.groups.mention_all_denied {
            return false;
        }
        self.groups
            .details
            .get(thread_id)
            .and_then(|detail| detail.can_mention_all)
            != Some(false)
    }

    pub(super) fn mention_options_for_active(&self) -> Vec<MentionOption> {
        let Some(thread_id) = self.state.selected_thread.as_deref() else {
            return Vec::new();
        };
        if !self.active_thread_is_group() || !self.member_mention_allowed(thread_id) {
            return Vec::new();
        }
        let own_username = self
            .state
            .account_summary
            .as_ref()
            .and_then(|summary| summary.own_username.clone());
        let mut options = Vec::new();
        let mut seen_labels = HashSet::new();
        if self.can_mention_all(thread_id) {
            options.push(MentionOption {
                id: "notify@all".into(),
                label: i18n::t("Everyone"),
                all: true,
            });
            seen_labels.insert(i18n::t("Everyone"));
        }
        let push_member = |member: &GroupMember,
                           options: &mut Vec<MentionOption>,
                           seen_labels: &mut HashSet<String>| {
            if member.id.is_empty() || is_self_member(member, own_username.as_deref()) {
                return;
            }
            let label = member_mention_label(member);
            if label.is_empty() || !seen_labels.insert(label.clone()) {
                return;
            }
            options.push(MentionOption {
                id: member.id.clone(),
                label,
                all: false,
            });
        };
        if let Some(members) = self.groups.members.get(thread_id) {
            for member in members {
                push_member(member, &mut options, &mut seen_labels);
            }
        }
        for option in &self.groups.registered_mentions {
            if seen_labels.insert(option.label.clone()) {
                options.push(option.clone());
            }
        }
        for member in &self.groups.mention_search_results {
            push_member(member, &mut options, &mut seen_labels);
        }
        options
    }

    pub(super) fn toggle_member_panel(&mut self, cx: &mut Context<Self>) {
        let opening = !self.groups.members_open;
        if opening {
            self.reset_contact_detail();
            self.groups.details_open = false;
            self.groups.members_open = true;
        } else {
            self.groups.members_open = false;
        }
        self.trace(serde_json::json!({
            "event": "thread.panel",
            "panel": "members",
            "open": self.groups.members_open,
        }));
        if opening
            && let Some(thread_id) = self.state.selected_thread.clone()
            && thread_id.ends_with("@chatroom")
        {
            self.ensure_group_context(&thread_id, cx);
        }
        cx.notify();
    }

    pub(super) fn toggle_details_panel(&mut self, cx: &mut Context<Self>) {
        let active = self.active_thread().cloned();
        if let Some(thread) = active
            .as_ref()
            .filter(|thread| super::thread_supports_contact_profile(thread))
        {
            let contact_id = super::thread_profile_id(thread);
            let showing_same_contact = self.groups.details_open
                && self
                    .contacts
                    .detail
                    .as_ref()
                    .is_some_and(|detail| detail.contact_id == contact_id);
            if showing_same_contact {
                self.close_contact_detail(cx);
            } else {
                self.open_contact_side_panel(&contact_id, cx);
            }
            return;
        }

        let showing_contact = self.contacts.detail.is_some();
        let next_open = showing_contact || !self.groups.details_open;
        self.reset_contact_detail();
        self.groups.details_open = next_open;
        self.trace(serde_json::json!({
            "event": "thread.panel",
            "panel": "details",
            "open": self.groups.details_open,
        }));
        if self.groups.details_open {
            self.groups.members_open = false;
            if let Some(thread) = active.as_ref().filter(|thread| thread.kind == "group") {
                self.ensure_group_context(&thread.id, cx);
            }
        }
        cx.notify();
    }

    pub(super) fn toggle_mention_picker(&mut self, cx: &mut Context<Self>) {
        if !self.active_thread_is_group() {
            return;
        }
        let Some(thread_id) = self.state.selected_thread.clone() else {
            return;
        };
        if !self.member_mention_allowed(&thread_id) {
            self.status(
                i18n::t("Mentions are unavailable for this conversation"),
                cx,
            );
            return;
        }
        self.groups.mention_picker_open = !self.groups.mention_picker_open;
        self.trace(serde_json::json!({
            "event": "thread.panel",
            "panel": "mention",
            "open": self.groups.mention_picker_open,
        }));
        if self.groups.mention_picker_open {
            self.ensure_group_context(&thread_id, cx);
            self.groups.mention_input_reset = true;
        }
        cx.notify();
    }

    pub(super) fn maybe_open_mention_picker(&mut self, cx: &mut Context<Self>) {
        if !self.active_thread_is_group() || self.groups.mention_picker_open {
            return;
        }
        let text = self.input_state.read(cx).value();
        if !text.ends_with('@') {
            return;
        }
        let Some(thread_id) = self.state.selected_thread.clone() else {
            return;
        };
        if !self.member_mention_allowed(&thread_id) {
            return;
        }
        self.groups.mention_picker_open = true;
        self.ensure_group_context(&thread_id, cx);
        cx.notify();
    }

    pub(super) fn insert_mention(
        &mut self,
        option: MentionOption,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self
            .groups
            .registered_mentions
            .iter()
            .any(|existing| existing.label == option.label)
        {
            self.groups.registered_mentions.push(option.clone());
        }
        let token = format!("@{}\u{2005}", option.label);
        self.input_state.update(cx, |state, cx| {
            state.insert(token, window, cx);
        });
        self.groups.mention_picker_open = false;
        self.groups.mention_search_seq = self.groups.mention_search_seq.wrapping_add(1);
        self.groups.mention_search_results.clear();
        self.groups.mention_input_reset = true;
        cx.notify();
    }

    pub(super) fn start_reply(&mut self, message: &Message, cx: &mut Context<Self>) {
        let server_id = message
            .server_id
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        if server_id.is_none() {
            self.status(i18n::t("Only saved messages can be quoted"), cx);
            return;
        }
        self.groups.reply_to = Some(message.clone());
        self.trace(serde_json::json!({
            "event": "message.reply",
            "message": message.id,
        }));
        cx.notify();
    }

    pub(super) fn cancel_reply(&mut self, cx: &mut Context<Self>) {
        self.groups.reply_to = None;
        cx.notify();
    }

    pub(super) fn reply_preview(&self) -> Option<String> {
        let message = self.groups.reply_to.as_ref()?;
        let body = message
            .body
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| trf!("[Message type {}]", message.kind));
        let sender = if message.direction.as_deref() == Some("outgoing") {
            i18n::t("Me")
        } else {
            message
                .sender_id
                .clone()
                .filter(|sender| !sender.is_empty())
                .unwrap_or_else(|| i18n::t("Them"))
        };
        let preview: String = body.chars().take(80).collect();
        Some(trf!("Replying to {}: {}", sender, preview))
    }

    pub(super) fn quote_target(&self) -> Option<wechat_hub_client::models::QuoteTarget> {
        let message = self.groups.reply_to.as_ref()?;
        let server_id = message
            .server_id
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())?;
        Some(wechat_hub_client::models::QuoteTarget {
            message_id: message.id.clone(),
            server_id: server_id.to_owned(),
        })
    }

    pub(super) fn build_mentions_for_send(&self, text: &str) -> Option<TextMentions> {
        if !self.active_thread_is_group() {
            return None;
        }
        let options = self.mention_options_for_active();
        wechat_hub_client::models::build_mentions(text, &options)
    }

    pub(super) fn apply_send_error(&mut self, error: &anyhow::Error) {
        let Some(api) = error.downcast_ref::<HubApiError>() else {
            return;
        };
        let code = api
            .code
            .as_deref()
            .map(|value| value.trim().to_ascii_lowercase())
            .unwrap_or_default();
        if code == "mention_all_forbidden" {
            self.groups.mention_all_denied = true;
        } else if code == "mention_all_permission_unavailable" {
            // Permission unknown; leave the picker as it is.
        } else if code == "forbidden" || (api.status == 403 && code.is_empty()) {
            self.groups.send_denied = true;
        }
        if self.groups.send_denied || self.groups.mention_all_denied {
            self.trace(serde_json::json!({
                "event": "send.restriction",
                "sendDenied": self.groups.send_denied,
                "mentionAllDenied": self.groups.mention_all_denied,
            }));
        }
    }

    pub(super) fn mark_thread_read(&mut self, thread: Thread, cx: &mut Context<Self>) {
        let id = thread.id.clone();
        let version = self.state.mark_thread_read_locally(&id);
        let Some(version) = version else {
            return;
        };
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let id_bg = id.clone();
            let result = cx
                .background_spawn(async move { hub.mark_thread_read(&account, &id_bg, &version) })
                .await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(result) => {
                    if let Some(next) = result
                        .get("version")
                        .and_then(|value| value.as_str())
                        .filter(|value| !value.is_empty())
                    {
                        this.state.set_thread_read_version(&id, next);
                    }
                    this.trace(serde_json::json!({
                        "event": "thread.read",
                        "thread": id,
                    }));
                    cx.notify();
                }
                Err(error) => {
                    this.trace(serde_json::json!({
                        "event": "thread.read.error",
                        "thread": id,
                        "error": format!("{error:#}"),
                    }));
                }
            });
        })
        .detach();
    }

    pub(super) fn mark_active_thread_read(&mut self, cx: &mut Context<Self>) {
        let Some(thread) = self.active_thread().cloned() else {
            return;
        };
        self.mark_thread_read(thread, cx);
        cx.notify();
    }

    pub(super) fn toggle_thread_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.groups.thread_search_open = !self.groups.thread_search_open;
        self.trace(serde_json::json!({
            "event": "thread.panel",
            "panel": "search",
            "open": self.groups.thread_search_open,
        }));
        if !self.groups.thread_search_open {
            self.groups.thread_search_seq = self.groups.thread_search_seq.wrapping_add(1);
            self.groups.thread_search_results.clear();
            self.groups.thread_searching = false;
            self.groups.thread_search_done = false;
            self.thread_search_input.update(cx, |state, cx| {
                state.set_value("", window, cx);
            });
        }
        cx.notify();
    }

    pub(super) fn thread_search_changed(&mut self, cx: &mut Context<Self>) {
        self.groups.thread_search_seq = self.groups.thread_search_seq.wrapping_add(1);
        let seq = self.groups.thread_search_seq;
        cx.spawn(async move |this, cx| {
            smol::Timer::after(Duration::from_millis(300)).await;
            let _ = this.update(cx, |this, cx| {
                if this.groups.thread_search_seq == seq {
                    this.run_thread_search(cx);
                }
            });
        })
        .detach();
    }

    pub(super) fn run_thread_search(&mut self, cx: &mut Context<Self>) {
        let keyword = self.thread_search_input.read(cx).value().trim().to_owned();
        if keyword.is_empty() {
            self.groups.thread_search_results.clear();
            self.groups.thread_searching = false;
            self.groups.thread_search_done = false;
            cx.notify();
            return;
        }
        let Some(thread_id) = self.state.selected_thread.clone() else {
            return;
        };
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            return;
        };
        self.groups.thread_search_seq = self.groups.thread_search_seq.wrapping_add(1);
        let seq = self.groups.thread_search_seq;
        let mut results: Vec<Message> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let lower = keyword.to_lowercase();
        for message in &self.state.messages {
            if message.thread_id == thread_id
                && message
                    .body
                    .as_deref()
                    .unwrap_or("")
                    .to_lowercase()
                    .contains(&lower)
                && seen.insert(message.id.clone())
            {
                results.push(message.clone());
                if results.len() >= THREAD_SEARCH_LIMIT {
                    break;
                }
            }
        }
        self.groups.thread_search_results = results.clone();
        self.groups.thread_search_done = results.len() >= THREAD_SEARCH_LIMIT;
        if results.len() >= THREAD_SEARCH_LIMIT {
            cx.notify();
            return;
        }
        self.groups.thread_searching = true;
        cx.notify();
        let thread_id_for_task = thread_id.clone();
        let keyword_for_task = keyword.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let mut collected = Vec::new();
                    let mut cursor: Option<String> = None;
                    for _ in 0..5 {
                        let page = hub.search_messages(
                            &account,
                            &keyword_for_task,
                            200,
                            cursor.as_deref(),
                        )?;
                        for message in page.items {
                            if message.thread_id == thread_id_for_task
                                && message
                                    .body
                                    .as_deref()
                                    .unwrap_or("")
                                    .to_lowercase()
                                    .contains(&keyword_for_task.to_lowercase())
                            {
                                collected.push(message);
                            }
                        }
                        cursor = page.next_cursor.filter(|next| !next.is_empty());
                        if cursor.is_none() {
                            break;
                        }
                        if collected.len() >= THREAD_SEARCH_LIMIT {
                            break;
                        }
                    }
                    Ok::<_, anyhow::Error>(collected)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if seq != this.groups.thread_search_seq {
                    return;
                }
                this.groups.thread_searching = false;
                this.groups.thread_search_done = true;
                match result {
                    Ok(found) => {
                        let mut merged = results;
                        let mut seen: HashSet<String> =
                            merged.iter().map(|message| message.id.clone()).collect();
                        for message in found {
                            if seen.insert(message.id.clone()) {
                                merged.push(message);
                                if merged.len() >= THREAD_SEARCH_LIMIT {
                                    break;
                                }
                            }
                        }
                        this.groups.thread_search_results = merged;
                        this.trace(serde_json::json!({
                            "event": "thread.search",
                            "thread": thread_id,
                            "count": this.groups.thread_search_results.len(),
                        }));
                    }
                    Err(error) => {
                        this.trace(serde_json::json!({
                            "event": "thread.search.error",
                            "error": format!("{error:#}"),
                        }));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn jump_to_search_result(&mut self, message: Message, cx: &mut Context<Self>) {
        self.groups.thread_search_open = false;
        if self.state.selected_thread.as_deref() != Some(message.thread_id.as_str()) {
            return;
        }
        if self.state.messages.iter().any(|item| item.id == message.id) {
            self.highlight_message(&message.id, cx);
            return;
        }
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            return;
        };
        let thread_id = message.thread_id.clone();
        let target = message.id.clone();
        let thread_id_for_task = thread_id.clone();
        let target_for_task = target.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let mut collected = Vec::new();
                    let mut cursor: Option<String> = None;
                    let mut found = false;
                    for _ in 0..20 {
                        let page = hub.list_messages_page(
                            &account,
                            &thread_id_for_task,
                            50,
                            cursor.as_deref(),
                        )?;
                        for item in page.items {
                            if item.id == target_for_task {
                                found = true;
                            }
                            collected.push(item);
                        }
                        if found {
                            break;
                        }
                        cursor = page.next_cursor.filter(|next| !next.is_empty());
                        if cursor.is_none() {
                            break;
                        }
                    }
                    Ok::<_, anyhow::Error>((collected, found))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.state.selected_thread.as_deref() != Some(thread_id.as_str()) {
                    return;
                }
                match result {
                    Ok((items, found)) => {
                        if !items.is_empty() {
                            this.state.set_messages(items);
                        }
                        if found {
                            this.highlight_message(&target, cx);
                        } else {
                            this.status(
                                i18n::t("Message is outside the loaded history window"),
                                cx,
                            );
                        }
                    }
                    Err(error) => {
                        this.status(
                            trf!(
                                "Could not load older messages: {}",
                                user_error_detail(&error)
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

    fn highlight_message(&mut self, id: &str, cx: &mut Context<Self>) {
        self.groups.highlight_message = Some(id.to_owned());
        self.trace(serde_json::json!({
            "event": "message.highlight",
            "message": id,
        }));
        cx.notify();
        let id_owned = id.to_owned();
        cx.spawn(async move |this, cx| {
            smol::Timer::after(Duration::from_millis(2400)).await;
            let _ = this.update(cx, |this, cx| {
                if this.groups.highlight_message.as_deref() == Some(id_owned.as_str()) {
                    this.groups.highlight_message = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn sync_pending_group_inputs(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.groups.mention_input_reset {
            self.groups.mention_input_reset = false;
            self.mention_search_input.update(cx, |state, cx| {
                state.set_value("", window, cx);
            });
        }
        let _ = window;
    }

    pub(super) fn render_thread_details_panel(
        &self,
        width: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let colors = cx.theme().colors;
        let thread = self.active_thread().cloned();
        let thread_id = thread
            .as_ref()
            .map(|thread| thread.id.clone())
            .unwrap_or_default();
        let display = thread
            .as_ref()
            .and_then(|thread| thread.display_name.clone())
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| thread_id.clone());
        let kind = thread.as_ref().map(|t| t.kind.clone()).unwrap_or_default();
        let unread = thread.as_ref().and_then(|t| t.unread_count).unwrap_or(0);
        let contact_id = thread
            .as_ref()
            .and_then(|thread| thread.peer_id.clone())
            .filter(|peer| !peer.is_empty())
            .unwrap_or_else(|| thread_id.clone());
        let can_open_contact =
            kind == "direct" && !contact_id.starts_with("gh_") && !contact_id.ends_with("@openim");
        let is_group = kind == "group";
        v_flex()
            .w(px(width))
            .h_full()
            .flex_shrink_0()
            .min_h(px(0.))
            .overflow_y_scrollbar()
            .border_l_1()
            .border_color(colors.border)
            .bg(theme::panel())
            .p_3()
            .gap_2()
            .child(
                h_flex()
                    .justify_between()
                    .child(div().text_lg().child(Label::new(i18n::t("Details"))))
                    .child(
                        Button::new("details-close")
                            .label(i18n::t("Close"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.groups.details_open = false;
                                cx.notify();
                            })),
                    ),
            )
            .when(thread.is_some(), |this| {
                this.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(Label::new(display))
                        .child(
                            div()
                                .text_xs()
                                .text_color(colors.muted_foreground)
                                .child(Label::new(trf!("ID: {}", thread_id))),
                        )
                        .child(div().text_xs().text_color(colors.muted_foreground).child(
                            Label::new(format!(
                                "{} · unread {}",
                                if is_group {
                                    i18n::t("Group")
                                } else {
                                    i18n::t("Direct")
                                },
                                unread
                            )),
                        )),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            Button::new("details-mark-read")
                                .label(i18n::t("Mark as read"))
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.mark_active_thread_read(cx)),
                                ),
                        )
                        .child(
                            Button::new("details-refresh")
                                .label(i18n::t("Refresh"))
                                .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                        )
                        .when(can_open_contact, |this| {
                            let id = contact_id.clone();
                            this.child(
                                Button::new("details-contact")
                                    .label(i18n::t("Contact profile"))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.open_contact_side_panel(&id, cx);
                                    })),
                            )
                        })
                        .when(is_group, |this| {
                            this.child(
                                Button::new("details-members")
                                    .label(i18n::t("Group members"))
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.toggle_member_panel(cx)),
                                    ),
                            )
                        })
                        .when(self.groups.send_denied, |this| {
                            this.child(div().text_xs().text_color(theme::danger_text()).child(
                                Label::new(i18n::t(
                                    "Sending is disabled after a permission refusal.",
                                )),
                            ))
                        }),
                )
            })
    }

    pub(super) fn render_group_members_panel(
        &self,
        width: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = cx.theme().colors;
        let Some(thread_id) = self.state.selected_thread.clone() else {
            return div().into_any_element();
        };
        let query = self
            .group_member_search_input
            .read(cx)
            .value()
            .trim()
            .to_owned();
        let search_active = !query.is_empty();
        let members: Vec<GroupMember> = if search_active {
            self.groups
                .member_search_results
                .clone()
                .unwrap_or_default()
        } else {
            self.groups
                .members
                .get(&thread_id)
                .cloned()
                .unwrap_or_default()
        };
        let loading = self.groups.members_loading.contains(&thread_id);
        let cursor = self
            .groups
            .member_cursors
            .get(&thread_id)
            .cloned()
            .flatten();
        let own_username = self
            .state
            .account_summary
            .as_ref()
            .and_then(|summary| summary.own_username.clone());
        let allowed = self.member_mention_allowed(&thread_id);
        let saved: HashSet<String> = self
            .contacts
            .contacts
            .iter()
            .map(super::contacts_ui::contact_peer)
            .collect();
        let detail = self.groups.details.get(&thread_id).cloned();
        let can_mention_all = self.can_mention_all(&thread_id);
        v_flex()
            .w(px(width))
            .h_full()
            .flex_shrink_0()
            .min_h(px(0.))
            .overflow_y_scrollbar()
            .border_l_1()
            .border_color(colors.border)
            .bg(theme::panel())
            .p_3()
            .gap_2()
            .child(
                h_flex()
                    .justify_between()
                    .child(div().text_lg().child(Label::new(i18n::t("Group members"))))
                    .child(
                        Button::new("members-close")
                            .label(i18n::t("Close"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.groups.members_open = false;
                                cx.notify();
                            })),
                    ),
            )
            .when_some(
                detail.as_ref().and_then(|d| d.display_name.clone()),
                |this, name| this.child(div().text_sm().child(Label::new(name))),
            )
            .when_some(
                detail.as_ref().and_then(|d| d.is_in_group),
                |this, in_group| {
                    if !in_group {
                        this.child(
                            div()
                                .text_xs()
                                .text_color(theme::danger_text())
                                .child(Label::new(i18n::t("You are no longer in this group."))),
                        )
                    } else {
                        this
                    }
                },
            )
            .child(Input::new(&self.group_member_search_input))
            .when_some(self.groups.members_error.clone(), |this, error| {
                this.child(
                    div()
                        .text_xs()
                        .text_color(theme::danger_text())
                        .child(Label::new(error)),
                )
            })
            .when(loading && members.is_empty(), |this| {
                this.child(
                    div()
                        .text_sm()
                        .text_color(colors.muted_foreground)
                        .child(Label::new(i18n::t("Loading members…"))),
                )
            })
            .when(allowed && can_mention_all && !search_active, |this| {
                let option = MentionOption {
                    id: "notify@all".into(),
                    label: i18n::t("Everyone"),
                    all: true,
                };
                this.child(
                    Button::new("members-mention-all")
                        .label("@Everyone")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.insert_mention(option.clone(), window, cx)
                        })),
                )
            })
            .children(members.into_iter().map(|member| {
                let self_member = is_self_member(&member, own_username.as_deref());
                let name = member_name(&member);
                let secondary = member_secondary_identity(&member, &name);
                let label = member_mention_label(&member);
                let key = if member.username.is_empty() {
                    member.id.clone()
                } else {
                    member.username.clone()
                };
                let saved_contact = !key.is_empty() && saved.contains(&key);
                let option = MentionOption {
                    id: member.id.clone(),
                    label: label.clone(),
                    all: false,
                };
                let profile_id = key.clone();
                h_flex()
                    .id(SharedString::from(format!("group-member-{}", member.id)))
                    .justify_between()
                    .gap_2()
                    .p_1()
                    .rounded_md()
                    .border_1()
                    .border_color(colors.border)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w(px(0.))
                            .child(Label::new(if self_member {
                                trf!("{} · You", name)
                            } else {
                                name.clone()
                            }))
                            .when(!secondary.is_empty(), |this| {
                                this.child(
                                    div()
                                        .text_xs()
                                        .text_color(colors.muted_foreground)
                                        .child(Label::new(secondary)),
                                )
                            }),
                    )
                    .when(!self_member, |this| {
                        this.child(
                            h_flex()
                                .gap_1()
                                .when(saved_contact, |this| {
                                    this.child(
                                        Button::new(SharedString::from(format!(
                                            "member-profile-{}",
                                            member.id
                                        )))
                                        .label(i18n::t("Profile"))
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                this.open_contact_side_panel(&profile_id, cx);
                                            }),
                                        ),
                                    )
                                })
                                .when(allowed && !label.is_empty(), |this| {
                                    this.child(
                                        Button::new(SharedString::from(format!(
                                            "member-mention-{}",
                                            member.id
                                        )))
                                        .label("@")
                                        .on_click(
                                            cx.listener(move |this, _, window, cx| {
                                                this.insert_mention(option.clone(), window, cx)
                                            }),
                                        ),
                                    )
                                }),
                        )
                    })
            }))
            .when(!search_active, |this| {
                this.when_some(cursor, |this, _| {
                    this.child(
                        Button::new("members-more")
                            .label(if loading {
                                i18n::t("Loading…")
                            } else {
                                i18n::t("Load more")
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let room = thread_id.clone();
                                this.load_more_group_members(&room, cx)
                            })),
                    )
                })
            })
            .into_any_element()
    }

    pub(super) fn render_mention_picker(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = cx.theme().colors;
        let query = self
            .mention_search_input
            .read(cx)
            .value()
            .trim()
            .to_lowercase();
        let mut options = self.mention_options_for_active();
        if !query.is_empty() {
            options.retain(|option| !option.all && option.label.to_lowercase().contains(&query));
        }
        let options_for_render = options.clone();
        div()
            .p_3()
            .border_t_1()
            .border_color(colors.border)
            .flex()
            .flex_col()
            .gap_2()
            .child(
                h_flex()
                    .justify_between()
                    .child(
                        div()
                            .text_sm()
                            .child(Label::new(i18n::t("Mention someone"))),
                    )
                    .child(
                        Button::new("mention-close")
                            .label(i18n::t("Close"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.groups.mention_picker_open = false;
                                cx.notify();
                            })),
                    ),
            )
            .child(Input::new(&self.mention_search_input))
            .child(
                div()
                    .max_h(px(180.))
                    .overflow_y_scrollbar()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .when(options.is_empty(), |this| {
                        this.child(
                            div()
                                .text_xs()
                                .text_color(colors.muted_foreground)
                                .child(Label::new(i18n::t("No members match this search."))),
                        )
                    })
                    .children(
                        options_for_render
                            .into_iter()
                            .enumerate()
                            .map(|(index, option)| {
                                let label = if option.all {
                                    "@Everyone".to_owned()
                                } else {
                                    format!("@{}", option.label)
                                };
                                Button::new(SharedString::from(format!(
                                    "mention-option-{index}-{}",
                                    option.id
                                )))
                                .label(label)
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        this.insert_mention(option.clone(), window, cx)
                                    },
                                ))
                            }),
                    ),
            )
    }
    pub(super) fn render_thread_search_panel(
        &self,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let colors = cx.theme().colors;
        let results = self.groups.thread_search_results.clone();
        let searching = self.groups.thread_searching;
        let done = self.groups.thread_search_done;
        div()
            .p_3()
            .border_b_1()
            .border_color(colors.border)
            .flex()
            .flex_col()
            .gap_2()
            .child(
                h_flex()
                    .justify_between()
                    .child(
                        div()
                            .text_sm()
                            .child(Label::new(i18n::t("Search this conversation"))),
                    )
                    .child(
                        Button::new("thread-search-close")
                            .label(i18n::t("Close"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                if this.groups.thread_search_open {
                                    this.toggle_thread_search(window, cx)
                                }
                            })),
                    ),
            )
            .child(Input::new(&self.thread_search_input))
            .when(searching, |this| {
                this.child(
                    div()
                        .text_xs()
                        .text_color(colors.muted_foreground)
                        .child(Label::new(i18n::t("Searching…"))),
                )
            })
            .when(!searching && done && results.is_empty(), |this| {
                this.child(
                    div()
                        .text_xs()
                        .text_color(colors.muted_foreground)
                        .child(Label::new(i18n::t("No matching messages"))),
                )
            })
            .when(!results.is_empty(), |this| {
                this.child(
                    div()
                        .max_h(px(180.))
                        .overflow_y_scrollbar()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .children(results.into_iter().map(|message| {
                            let sender = if message.direction.as_deref() == Some("outgoing") {
                                i18n::t("Me").to_owned()
                            } else {
                                message
                                    .sender_id
                                    .clone()
                                    .filter(|sender| !sender.is_empty())
                                    .unwrap_or_else(|| i18n::t("Them").to_owned())
                            };
                            let body: String = message
                                .body
                                .clone()
                                .unwrap_or_default()
                                .chars()
                                .take(80)
                                .collect();
                            let key = message.id.clone();
                            Button::new(SharedString::from(format!("thread-search-hit-{key}")))
                                .label(format!("{sender}: {body}"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.jump_to_search_result(message.clone(), cx)
                                }))
                        })),
                )
            })
    }
}
