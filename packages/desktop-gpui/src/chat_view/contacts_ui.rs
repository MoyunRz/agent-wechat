//! Contacts directory, contact detail editor, WeChat discovery and friend
//! request preflight, plus shared contact-request display helpers.

use super::*;
use gpui_kit::component::Selectable as _;
use std::collections::HashSet;
use wechat_hub_client::client::HubApiError;
use wechat_hub_client::models::{
    Contact, ContactDiscovery, ContactPrivacySettings, ContactRequest, GroupSummary,
};

const PRIVACY_VERSION_HINT: &str =
    "Refresh the contact profile before changing remarks or relationship privacy.";
const PRIVACY_UNAVAILABLE_HINT: &str =
    "This contact is not an ordinary friend, or its profile has not synced yet.";
const PRIVACY_SYNC_WAIT_STATUS: &str = "Relationship privacy saved; waiting for sync…";
/// Below this list width the contact search row keeps its WeChat-ID lookup
/// button icon-only so the label never collides with the search field.
const CONTACTS_FIND_LABEL_MIN_WIDTH: f32 = 260.0;

fn privacy_version_hint() -> String {
    i18n::t(PRIVACY_VERSION_HINT)
}

fn privacy_unavailable_hint() -> String {
    i18n::t(PRIVACY_UNAVAILABLE_HINT)
}

fn contacts_find_shows_label(list_width: f32) -> bool {
    list_width >= CONTACTS_FIND_LABEL_MIN_WIDTH
}

fn is_privacy_sync_wait_status(status: Option<&str>) -> bool {
    status.is_some_and(|status| status == i18n::t(PRIVACY_SYNC_WAIT_STATUS))
}

fn contact_detail_card() -> Div {
    v_flex()
        .w_full()
        .rounded(px(16.))
        .border_1()
        .border_color(theme::border())
        .bg(theme::panel())
        .shadow_sm()
}

fn contact_detail_section_header(icon: IconName, title: String) -> impl IntoElement {
    h_flex()
        .gap(px(9.))
        .child(
            div()
                .size(px(28.))
                .flex_shrink_0()
                .rounded(px(9.))
                .bg(theme::accent_soft())
                .flex()
                .items_center()
                .justify_center()
                .child(Icon::new(icon).size(px(15.)).text_color(theme::accent())),
        )
        .child(
            div()
                .text_size(px(14.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text())
                .child(title),
        )
}

fn contact_detail_toggle_row(
    id: &'static str,
    icon: IconName,
    label: String,
    description: String,
    checked: bool,
    disabled: bool,
    on_change: impl Fn(&bool, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let accessibility_label = label.clone();
    h_flex()
        .w_full()
        .items_center()
        .gap(px(12.))
        .p(px(12.))
        .rounded(px(12.))
        .border_1()
        .border_color(theme::border())
        .bg(theme::panel_soft())
        .child(
            div()
                .size(px(30.))
                .flex_shrink_0()
                .rounded(px(9.))
                .border_1()
                .border_color(theme::border())
                .bg(if checked {
                    theme::accent_soft()
                } else {
                    theme::panel_elevated()
                })
                .flex()
                .items_center()
                .justify_center()
                .child(Icon::new(icon).size(px(15.)).text_color(if checked {
                    theme::accent()
                } else {
                    theme::muted()
                })),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w(px(0.))
                .gap(px(2.))
                .child(
                    div()
                        .text_size(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::text())
                        .child(label),
                )
                .child(
                    div()
                        .text_size(px(11.))
                        .line_height(relative(1.4))
                        .text_color(theme::muted())
                        .child(description),
                ),
        )
        .child(
            h_flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(10.))
                .child(
                    div()
                        .text_size(px(11.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if checked {
                            theme::accent()
                        } else {
                            theme::muted_soft()
                        })
                        .child(if checked {
                            i18n::t("On")
                        } else {
                            i18n::t("Off")
                        }),
                )
                .child(
                    Switch::new(id)
                        .checked(checked)
                        .disabled(disabled)
                        .accessibility_id(id)
                        .accessibility_label(accessibility_label)
                        .on_change(on_change),
                ),
        )
}

#[derive(Clone, Debug)]
pub(super) struct ContactDetailState {
    pub contact_id: String,
    pub profile: Option<Contact>,
    pub loading: bool,
    pub error: Option<String>,
    pub remark: String,
    pub saved_remark: String,
    pub remark_edit_seq: u64,
    pub remark_sync_pending: bool,
    pub saving_remark: bool,
    pub saving_privacy: bool,
    pub removing: bool,
    pub confirm_remove: bool,
    pub removed: bool,
    pub status: Option<String>,
    pub status_failed: bool,
    pub seq: u64,
}

impl ContactDetailState {
    fn new(contact_id: String) -> Self {
        Self {
            contact_id,
            profile: None,
            loading: true,
            error: None,
            remark: String::new(),
            saved_remark: String::new(),
            remark_edit_seq: 0,
            remark_sync_pending: false,
            saving_remark: false,
            saving_privacy: false,
            removing: false,
            confirm_remove: false,
            removed: false,
            status: None,
            status_failed: false,
            seq: 0,
        }
    }
}

pub(super) struct ContactsState {
    pub loaded: bool,
    pub loading: bool,
    pub error: Option<String>,
    pub contacts: Vec<Contact>,
    pub expanded: HashSet<String>,
    pub syncing: bool,
    pub sync_status: Option<String>,
    pub sync_failed: bool,
    pub syncing_groups: bool,
    pub group_sync_status: Option<String>,
    pub group_sync_failed: bool,
    pub detail: Option<ContactDetailState>,
    pub discovery: Option<ContactDiscovery>,
    pub discovery_query: String,
    pub discovering: bool,
    pub discovery_error: Option<String>,
    pub request_sending: bool,
    pub request_sent: bool,
    pub request_uncertain: bool,
    pub request_error: Option<String>,
    pub request_privacy: ContactPrivacySettings,
    pub seq: u64,
    pub discovery_seq: u64,
}

impl Default for ContactsState {
    fn default() -> Self {
        let mut expanded = HashSet::new();
        expanded.insert("personal".to_owned());
        Self {
            loaded: false,
            loading: false,
            error: None,
            contacts: Vec::new(),
            expanded,
            syncing: false,
            sync_status: None,
            sync_failed: false,
            syncing_groups: false,
            group_sync_status: None,
            group_sync_failed: false,
            detail: None,
            discovery: None,
            discovery_query: String::new(),
            discovering: false,
            discovery_error: None,
            request_sending: false,
            request_sent: false,
            request_uncertain: false,
            request_error: None,
            request_privacy: ContactPrivacySettings::default(),
            seq: 0,
            discovery_seq: 0,
        }
    }
}

pub(super) fn contact_peer(contact: &Contact) -> String {
    let username = contact.username.trim();
    if username.is_empty() {
        contact.id.trim().to_owned()
    } else {
        username.to_owned()
    }
}

fn trimmed(value: &Option<String>) -> Option<&str> {
    value
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

pub(super) fn contact_name(contact: &Contact) -> String {
    let peer = contact_peer(contact);
    let name = trimmed(&contact.display_name)
        .or_else(|| trimmed(&contact.remark))
        .or_else(|| trimmed(&contact.nickname))
        .map(str::to_owned)
        .unwrap_or_else(|| peer.clone());
    if peer.ends_with("@openim") && (name.is_empty() || name == peer) {
        i18n::t("WeCom customer service")
    } else {
        name
    }
}

fn openim_name(contact: &Contact) -> String {
    let peer = contact_peer(contact);
    if !peer.ends_with("@openim") {
        return contact_name(contact);
    }
    let name = trimmed(&contact.remark)
        .or_else(|| trimmed(&contact.nickname))
        .or_else(|| trimmed(&contact.display_name))
        .unwrap_or("");
    if name.is_empty() || name == peer {
        i18n::t("WeCom customer service")
    } else {
        name.to_owned()
    }
}

fn openim_counts(contacts: &[Contact]) -> HashMap<String, usize> {
    let mut counts = HashMap::new();
    for contact in contacts {
        *counts.entry(openim_name(contact)).or_insert(0) += 1;
    }
    counts
}

pub(super) fn contact_display_name(contact: &Contact, counts: &HashMap<String, usize>) -> String {
    let name = openim_name(contact);
    let peer = contact_peer(contact);
    if peer.ends_with("@openim") && counts.get(&name).copied().unwrap_or(0) > 1 {
        let digits: String = peer.chars().filter(|ch| ch.is_ascii_digit()).collect();
        if digits.len() >= 4 {
            return format!("{name} ·{}", &digits[digits.len() - 4..]);
        }
    }
    name
}

fn contact_category(contact: &Contact) -> Option<&str> {
    contact
        .classification
        .as_ref()
        .and_then(|classification| classification.category.as_deref())
}

fn business_kind(contact: &Contact) -> Option<&str> {
    contact
        .classification
        .as_ref()
        .and_then(|classification| classification.business_kind.as_deref())
}

fn is_non_personal(category: Option<&str>) -> bool {
    matches!(
        category,
        Some("system" | "business" | "openim" | "openimCustomerService" | "group")
    )
}

pub(super) fn personal_contacts(contacts: &[Contact]) -> Vec<&Contact> {
    let business_usernames: HashSet<&str> = contacts
        .iter()
        .filter(|contact| contact_category(contact) == Some("business"))
        .map(|contact| contact.username.trim())
        .filter(|username| !username.is_empty())
        .collect();
    let personal: Vec<&Contact> = contacts
        .iter()
        .filter(|contact| {
            if is_non_personal(contact_category(contact)) {
                return false;
            }
            let username = contact.username.trim();
            if !username.is_empty() && business_usernames.contains(username) {
                return false;
            }
            !username.ends_with("@chatroom")
        })
        .collect();
    let confirmed: Vec<&Contact> = personal
        .iter()
        .copied()
        .filter(|contact| contact.local_type.is_some())
        .collect();
    if confirmed.is_empty() {
        personal
    } else {
        confirmed
    }
}

pub(super) fn official_contacts(contacts: &[Contact]) -> Vec<&Contact> {
    contacts
        .iter()
        .filter(|contact| {
            contact.username.trim().starts_with("gh_")
                && business_kind(contact).unwrap_or("official_account") == "official_account"
        })
        .collect()
}

pub(super) fn service_contacts(contacts: &[Contact]) -> Vec<&Contact> {
    contacts
        .iter()
        .filter(|contact| {
            if contact_category(contact) != Some("business") {
                return false;
            }
            let username = contact.username.trim();
            if username.starts_with("gh_") {
                matches!(business_kind(contact), None | Some("service_account"))
            } else {
                business_kind(contact) == Some("service_account")
            }
        })
        .collect()
}

pub(super) fn wecom_contacts(contacts: &[Contact]) -> Vec<&Contact> {
    contacts
        .iter()
        .filter(|contact| {
            matches!(
                contact_category(contact),
                Some("openim" | "openimCustomerService")
            ) || contact.username.trim().ends_with("@openim")
        })
        .filter(|contact| contact.local_type.is_some())
        .collect()
}

pub(super) fn system_contacts(contacts: &[Contact]) -> Vec<&Contact> {
    contacts
        .iter()
        .filter(|contact| contact_category(contact) == Some("system"))
        .collect()
}

fn contact_matches(
    contact: &Contact,
    keyword: &str,
    counts: &HashMap<String, usize>,
    known_names: &HashMap<String, String>,
) -> bool {
    let peer = contact_peer(contact);
    let fields = [
        Some(contact_display_name(contact, counts)),
        known_names.get(&peer).cloned(),
        contact.display_name.clone(),
        contact.nickname.clone(),
        contact.remark.clone(),
        contact.alias.clone(),
        Some(contact.username.clone()),
        Some(contact.id.clone()),
    ];
    fields.into_iter().flatten().any(|field| {
        field
            .trim()
            .to_lowercase()
            .contains(&keyword.to_lowercase())
    })
}

pub(super) fn request_name(item: &ContactRequest) -> String {
    let name = item.display_name.trim();
    if !name.is_empty() {
        name.to_owned()
    } else if !item.peer_id.trim().is_empty() {
        item.peer_id.clone()
    } else {
        item.id.clone()
    }
}

pub(super) fn request_status(item: &ContactRequest) -> String {
    if item.actionable {
        i18n::t("Ready to handle")
    } else if item.is_contact || item.state == "contact" {
        i18n::t("Already friends")
    } else if item.state == "request_sent" {
        i18n::t("Waiting for confirmation")
    } else {
        i18n::t("Handled")
    }
}

pub(super) fn request_direction_label(item: &ContactRequest) -> String {
    if item.direction == "outgoing" {
        i18n::t("Sent request")
    } else {
        i18n::t("Received request")
    }
}

pub(super) fn request_message_side(direction: &str) -> String {
    if direction == "outgoing" {
        i18n::t("Sent by me")
    } else {
        i18n::t("Sent by them")
    }
}

/// Formats Unix seconds as a compact UTC timestamp without pulling in a date
/// library. The value is informational only.
pub(super) fn format_request_time(seconds: i64) -> String {
    if seconds <= 0 {
        return i18n::t("Unknown");
    }
    let days = seconds.div_euclid(86_400);
    let secs = seconds.rem_euclid(86_400);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    if month <= 2 {
        year += 1;
    }
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02} UTC",
        secs / 3600,
        (secs % 3600) / 60
    )
}

fn privacy_hint(code: &str) -> String {
    match code {
        "contact_privacy_unresolved" => {
            i18n::t("Refresh the contact profile before setting privacy.")
        }
        "ordinary_contact_required" => {
            i18n::t("This contact does not support relationship privacy.")
        }
        "profile_identity_unavailable" => {
            i18n::t("Local profile unavailable; sign in again and retry.")
        }
        _ => i18n::t("The contact's relationship settings cannot be read right now."),
    }
}

fn operation_failure_message(state: &str) -> String {
    if state == "needs_review" {
        i18n::t("Outcome unknown. Refresh before trying again.")
    } else {
        i18n::t("The operation did not complete. Try again later.")
    }
}

impl ChatView {
    pub(super) fn contacts_view_activated(&mut self, cx: &mut Context<Self>) {
        if !self.contacts.loaded && !self.contacts.loading {
            self.load_contacts_directory(false, cx);
        }
    }

    pub(super) fn load_contacts_directory(&mut self, force: bool, cx: &mut Context<Self>) {
        if !force && (self.contacts.loading || self.contacts.loaded) {
            return;
        }
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            return;
        };
        if !self.state.is_signed_in() {
            return;
        }
        self.contacts.seq = self.contacts.seq.wrapping_add(1);
        let seq = self.contacts.seq;
        self.contacts.loading = true;
        self.contacts.error = None;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { tasks::fetch_contact_directory(&hub, &account) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if seq != this.contacts.seq {
                    return;
                }
                this.contacts.loading = false;
                match result {
                    Ok(contacts) => {
                        this.trace(serde_json::json!({
                            "event": "contacts.directory",
                            "count": contacts.len(),
                        }));
                        this.contacts.contacts = contacts;
                        this.contacts.loaded = true;
                        this.contacts.error = None;
                        this.apply_contact_names();
                        cx.notify();
                    }
                    Err(error) => {
                        this.trace(serde_json::json!({
                            "event": "contacts.directory.error",
                            "error": format!("{error:#}"),
                        }));
                        this.contacts.error = Some(trf!(
                            "Could not read contacts: {}",
                            user_error_detail(&error)
                        ));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    pub(super) fn apply_contact_names(&mut self) {
        let names: HashMap<String, String> = self
            .contacts
            .contacts
            .iter()
            .map(|contact| (contact_peer(contact), contact_name(contact)))
            .filter(|(peer, name)| !peer.is_empty() && !name.is_empty() && name != peer)
            .collect();
        for thread in &mut self.state.threads {
            if thread.kind == "direct" {
                let peer = thread
                    .peer_id
                    .as_deref()
                    .unwrap_or(thread.id.as_str())
                    .trim();
                if let Some(name) = names.get(peer) {
                    thread.display_name = Some(name.clone());
                }
            }
        }
        for thread in &mut self.draft_threads {
            if thread.kind == "direct" {
                let peer = thread
                    .peer_id
                    .as_deref()
                    .unwrap_or(thread.id.as_str())
                    .trim();
                if let Some(name) = names.get(peer) {
                    thread.display_name = Some(name.clone());
                }
            }
        }
    }

    pub(super) fn toggle_contact_group(&mut self, key: &str, cx: &mut Context<Self>) {
        let expanded = !self.contacts.expanded.remove(key);
        if expanded {
            self.contacts.expanded.insert(key.to_owned());
        }
        self.trace(serde_json::json!({
            "event": "contact.group",
            "key": key,
            "expanded": expanded,
        }));
        cx.notify();
    }

    pub(super) fn sync_contacts(&mut self, cx: &mut Context<Self>) {
        if self.contacts.syncing || self.contacts.loading {
            return;
        }
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            self.contacts.sync_failed = true;
            self.contacts.sync_status = Some(i18n::t("No account to sync"));
            cx.notify();
            return;
        };
        if !self.state.is_signed_in() {
            self.contacts.sync_failed = true;
            self.contacts.sync_status = Some(i18n::t("Sign in before syncing contacts"));
            cx.notify();
            return;
        }
        self.contacts.syncing = true;
        self.contacts.sync_failed = false;
        self.contacts.sync_status = Some(i18n::t("Syncing contacts…"));
        self.trace(serde_json::json!({
            "event": "contacts.sync.request",
            "account": account,
        }));
        cx.spawn(async move |this, cx| {
            let account_bg = account.clone();
            let result = cx
                .background_spawn(async move {
                    let operation = hub.sync_contacts(&account_bg)?;
                    Ok::<_, anyhow::Error>(tasks::wait_operation(
                        &hub,
                        &account_bg,
                        operation,
                        Duration::from_millis(1500),
                        Duration::from_secs(120),
                        || false,
                    ))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.contacts.syncing = false;
                match result {
                    Ok(wait) if wait.terminal && wait.operation.state == "succeeded" => {
                        this.contacts.sync_failed = false;
                        this.contacts.sync_status = Some(i18n::t("Contacts synced"));
                        this.trace(serde_json::json!({
                            "event": "contacts.sync.result",
                            "state": wait.operation.state,
                        }));
                        this.load_contacts_directory(true, cx);
                    }
                    Ok(wait) => {
                        let message = if wait.terminal {
                            operation_failure_message(&wait.operation.state).to_owned()
                        } else {
                            trf!(
                                "Contact sync did not finish ({})",
                                wait.detail.unwrap_or_else(|| "unknown".into())
                            )
                        };
                        this.contacts.sync_failed = true;
                        this.contacts.sync_status = Some(message);
                        this.trace(serde_json::json!({
                            "event": "contacts.sync.result",
                            "state": wait.operation.state,
                            "terminal": wait.terminal,
                        }));
                    }
                    Err(error) => {
                        this.contacts.sync_failed = true;
                        this.contacts.sync_status =
                            Some(trf!("Contact sync failed: {}", user_error_detail(&error)));
                        this.trace(serde_json::json!({
                            "event": "contacts.sync.error",
                            "error": format!("{error:#}"),
                        }));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn sync_groups(&mut self, cx: &mut Context<Self>) {
        if self.contacts.syncing_groups {
            return;
        }
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            return;
        };
        if !self.state.is_signed_in() {
            self.contacts.group_sync_failed = true;
            self.contacts.group_sync_status = Some(i18n::t("Sign in before syncing groups"));
            cx.notify();
            return;
        }
        self.contacts.syncing_groups = true;
        self.contacts.group_sync_failed = false;
        self.contacts.group_sync_status = Some(i18n::t("Syncing groups…"));
        cx.spawn(async move |this, cx| {
            let account_bg = account.clone();
            let result = cx
                .background_spawn(async move {
                    let operation = hub.sync_groups(&account_bg)?;
                    Ok::<_, anyhow::Error>(tasks::wait_operation(
                        &hub,
                        &account_bg,
                        operation,
                        Duration::from_millis(1500),
                        Duration::from_secs(120),
                        || false,
                    ))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.contacts.syncing_groups = false;
                match result {
                    Ok(wait) if wait.terminal && wait.operation.state == "succeeded" => {
                        this.contacts.group_sync_failed = false;
                        this.contacts.group_sync_status = Some(i18n::t("Groups synced"));
                        this.refresh(cx);
                    }
                    Ok(wait) => {
                        this.contacts.group_sync_failed = true;
                        this.contacts.group_sync_status = Some(if wait.terminal {
                            operation_failure_message(&wait.operation.state).to_owned()
                        } else {
                            i18n::t("Group sync did not finish")
                        });
                    }
                    Err(error) => {
                        this.contacts.group_sync_failed = true;
                        this.contacts.group_sync_status =
                            Some(trf!("Group sync failed: {}", user_error_detail(&error)));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Lists the hub's read-only group directory; never creates a group.
    pub(super) fn list_groups(&mut self, cx: &mut Context<Self>) {
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            return;
        };
        if !self.state.is_signed_in() {
            return;
        }
        let search = self
            .contacts_search_input
            .read(cx)
            .value()
            .trim()
            .to_owned();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { hub.list_groups(&account, 100, None, &search) })
                .await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(page) => {
                    let groups: Vec<GroupSummary> = page
                        .items
                        .into_iter()
                        .filter(GroupSummary::is_live)
                        .collect();
                    this.trace(serde_json::json!({
                        "event": "groups.list",
                        "count": groups.len(),
                    }));
                    this.groups.group_list = groups;
                    this.groups.group_list_error = None;
                    cx.notify();
                }
                Err(error) => {
                    this.groups.group_list_error =
                        Some(trf!("Group list failed: {}", user_error_detail(&error)));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn start_chat_with_query(&mut self, cx: &mut Context<Self>) {
        let query = self
            .contacts_search_input
            .read(cx)
            .value()
            .trim()
            .to_owned();
        if !query.is_empty() {
            self.start_chat_by_id(&query, cx);
        }
    }

    pub(super) fn start_chat_with_contact(&mut self, contact: &Contact, cx: &mut Context<Self>) {
        let peer = contact_peer(contact);
        if peer.is_empty() {
            return;
        }
        let name = contact_name(contact);
        self.start_draft_chat(&peer, &name, cx);
        if !peer.starts_with("gh_") && !peer.ends_with("@openim") {
            self.refresh_authoritative_contact(peer, cx);
        }
    }

    pub(super) fn start_chat_by_id(&mut self, raw_id: &str, cx: &mut Context<Self>) {
        let id = raw_id.trim();
        if id.is_empty() {
            return;
        }
        self.start_draft_chat(id, id, cx);
    }

    pub(super) fn start_draft_chat(
        &mut self,
        id: &str,
        display_name: &str,
        cx: &mut Context<Self>,
    ) {
        if !self.state.is_signed_in() {
            self.status(i18n::t("Sign in before starting a chat"), cx);
            return;
        }
        self.active_view = RailView::Chats;
        self.reset_contact_detail();
        self.groups.details_open = false;
        self.groups.members_open = false;
        if let Some(index) = self.state.threads.iter().position(|thread| thread.id == id) {
            let thread = self.state.threads[index].clone();
            if self.state.select_thread(thread.id.clone()) {
                self.reset_media_view();
            }
            if thread.kind == "group" {
                self.ensure_group_context(&thread.id, cx);
            }
            self.refresh(cx);
            self.mark_thread_read(thread, cx);
            cx.notify();
            return;
        }
        if self.state.open_draft_thread(id, Some(display_name)) {
            if let Some(thread) = self.state.threads.first().cloned()
                && !self.draft_threads.iter().any(|draft| draft.id == thread.id)
            {
                self.draft_threads.push(thread);
            }
            self.reset_media_view();
            self.trace(serde_json::json!({
                "event": "thread.draft",
                "id": id,
                "displayName": display_name,
            }));
            cx.notify();
        }
    }

    fn refresh_authoritative_contact(&mut self, username: String, cx: &mut Context<Self>) {
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let operation = hub.refresh_contact_profile(&account, &username)?;
                    Ok::<_, anyhow::Error>(tasks::wait_operation(
                        &hub,
                        &account,
                        operation,
                        Duration::from_millis(600),
                        Duration::from_secs(12),
                        || false,
                    ))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if matches!(
                    result,
                    Ok(wait) if wait.terminal && wait.operation.state == "succeeded"
                ) {
                    this.load_contacts_directory(true, cx);
                }
            });
        })
        .detach();
    }

    pub(super) fn discover_contact(&mut self, cx: &mut Context<Self>) {
        if self.contacts.discovering {
            return;
        }
        let query = self
            .contacts_search_input
            .read(cx)
            .value()
            .trim()
            .to_owned();
        if query.is_empty() {
            self.contacts.discovery_error =
                Some(i18n::t("Enter a WeChat ID or phone number first"));
            cx.notify();
            return;
        }
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            return;
        };
        if !self.state.is_signed_in() {
            self.contacts.discovery_error = Some(i18n::t("Sign in before searching WeChat"));
            cx.notify();
            return;
        }
        self.contacts.discovery_seq = self.contacts.discovery_seq.wrapping_add(1);
        let seq = self.contacts.discovery_seq;
        self.contacts.discovering = true;
        self.contacts.discovery_error = None;
        self.contacts.discovery = None;
        self.contacts.request_sent = false;
        self.contacts.request_uncertain = false;
        self.contacts.request_error = None;
        self.contacts.request_privacy = ContactPrivacySettings::default();
        self.contacts.discovery_query = query.clone();
        self.trace(serde_json::json!({
            "event": "contact.discover.request",
            "account": account,
        }));
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { hub.discover_contact(&account, &query) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if seq != this.contacts.discovery_seq {
                    return;
                }
                this.contacts.discovering = false;
                match result {
                    Ok(discovery) => {
                        this.trace(serde_json::json!({
                            "event": "contact.discover",
                            "found": discovery.contact_id.is_some()
                                || discovery.recipient_ref.is_some()
                                || discovery.request.is_some(),
                            "source": discovery.source,
                            "hasRequest": discovery.request.is_some(),
                        }));
                        this.contacts.discovery = Some(discovery);
                        this.contacts.discovery_error = None;
                    }
                    Err(error) => {
                        this.trace(serde_json::json!({
                            "event": "contact.discover.error",
                            "error": format!("{error:#}"),
                        }));
                        let message = match error.downcast_ref::<HubApiError>() {
                            Some(api)
                                if api.status == 400
                                    || api.status == 404
                                    || api.code.as_deref()
                                        == Some("contact_discovery_rejected") =>
                            {
                                i18n::t("No WeChat account found for that ID")
                            }
                            Some(api) if matches!(api.status, 401 | 403 | 409) => {
                                i18n::t("Sign in and finish syncing before searching WeChat")
                            }
                            _ => trf!("WeChat search failed: {}", user_error_detail(&error)),
                        };
                        this.contacts.discovery_error = Some(message);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn toggle_request_privacy(&mut self, field: &str, cx: &mut Context<Self>) {
        let privacy = &mut self.contacts.request_privacy;
        match field {
            "chats_only" => privacy.chats_only = !privacy.chats_only,
            "hide_my_posts" => privacy.hide_my_posts = !privacy.hide_my_posts,
            "hide_their_posts" => privacy.hide_their_posts = !privacy.hide_their_posts,
            _ => {}
        }
        cx.notify();
    }

    pub(super) fn send_contact_request(&mut self, cx: &mut Context<Self>) {
        if self.contacts.request_sending || self.contacts.request_sent {
            return;
        }
        if self.contacts.request_uncertain {
            return;
        }
        let Some(discovery) = self.contacts.discovery.clone() else {
            return;
        };
        let Some(recipient_ref) = discovery
            .recipient_ref
            .clone()
            .filter(|value| !value.trim().is_empty())
        else {
            self.contacts.request_error =
                Some(i18n::t("This account cannot receive a request right now"));
            cx.notify();
            return;
        };
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            return;
        };
        let message = self
            .contact_request_input
            .read(cx)
            .value()
            .trim()
            .to_owned();
        let privacy = self.contacts.request_privacy.clone();
        self.contacts.request_sending = true;
        self.contacts.request_error = None;
        self.trace(serde_json::json!({
            "event": "contact.request.send.request",
            "account": account,
        }));
        cx.spawn(async move |this, cx| {
            let operation = cx
                .background_spawn({
                    let account = account.clone();
                    let hub = hub.clone();
                    async move {
                        hub.send_contact_request(&account, &recipient_ref, &message, Some(&privacy))
                    }
                })
                .await;
            let result = match operation {
                Ok(operation) => Ok(cx
                    .background_spawn({
                        let account = account.clone();
                        let hub = hub.clone();
                        async move {
                            tasks::wait_operation(
                                &hub,
                                &account,
                                operation,
                                Duration::from_millis(1500),
                                Duration::from_secs(120),
                                || false,
                            )
                        }
                    })
                    .await),
                Err(error) => Err(error),
            };
            let _ = this.update(cx, |this, cx| {
                this.contacts.request_sending = false;
                match result {
                    Ok(wait) if wait.terminal && wait.operation.state == "succeeded" => {
                        this.contacts.request_sent = true;
                        this.contacts.request_error = None;
                        this.trace(serde_json::json!({
                            "event": "contact.request.sent",
                            "operation": wait.operation.id,
                        }));
                    }
                    Ok(wait) if wait.operation.state == "needs_review" => {
                        this.contacts.request_uncertain = true;
                        this.contacts.request_error = Some(i18n::t(
                            "Outcome unknown. Refresh the friend request inbox before retrying.",
                        ));
                        this.trace(serde_json::json!({
                            "event": "contact.request.needs_review",
                            "operation": wait.operation.id,
                        }));
                    }
                    Ok(wait) => {
                        let message = if wait.terminal {
                            operation_failure_message(&wait.operation.state).to_owned()
                        } else {
                            trf!(
                                "Request did not finish ({})",
                                wait.detail.unwrap_or_else(|| "unknown".into())
                            )
                        };
                        this.contacts.request_error = Some(message);
                        this.trace(serde_json::json!({
                            "event": "contact.request.failed",
                            "state": wait.operation.state,
                            "terminal": wait.terminal,
                        }));
                    }
                    Err(error) => {
                        let message = match error.downcast_ref::<HubApiError>() {
                            Some(api) if matches!(api.status, 401 | 403 | 409) => {
                                i18n::t("Sign in and finish syncing before sending requests")
                            }
                            _ => trf!("Friend request failed: {}", user_error_detail(&error)),
                        };
                        this.contacts.request_error = Some(message);
                        this.trace(serde_json::json!({
                            "event": "contact.request.error",
                            "error": format!("{error:#}"),
                        }));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn open_contact_detail(&mut self, contact_id: &str, cx: &mut Context<Self>) {
        let contact_id = contact_id.trim().to_owned();
        if contact_id.is_empty() {
            return;
        }
        if let Some(account_id) = self.state.account.clone() {
            self.load_avatar(account_id, contact_id.clone(), cx);
        }
        self.contacts.detail = Some(ContactDetailState::new(contact_id));
        self.trace(serde_json::json!({
            "event": "contact.detail.open",
            "id": self.contacts.detail.as_ref().map(|detail| detail.contact_id.clone()),
        }));
        self.load_contact_profile(cx);
        cx.notify();
    }

    pub(super) fn reset_contact_detail(&mut self) {
        if let Some(detail) = &mut self.contacts.detail {
            detail.remark_edit_seq = detail.remark_edit_seq.wrapping_add(1);
        }
        self.contacts.detail = None;
    }

    pub(super) fn open_contact_side_panel(&mut self, contact_id: &str, cx: &mut Context<Self>) {
        let contact_id = contact_id.trim();
        if contact_id.is_empty() {
            return;
        }
        self.groups.members_open = false;
        let already_showing = self.groups.details_open
            && self
                .contacts
                .detail
                .as_ref()
                .is_some_and(|detail| detail.contact_id == contact_id);
        if already_showing {
            cx.notify();
            return;
        }
        self.groups.details_open = true;
        self.open_contact_detail(contact_id, cx);
    }

    pub(super) fn close_contact_detail(&mut self, cx: &mut Context<Self>) {
        self.reset_contact_detail();
        self.groups.details_open = false;
        cx.notify();
    }

    fn load_contact_profile(&mut self, cx: &mut Context<Self>) {
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            return;
        };
        let Some(detail) = &self.contacts.detail else {
            return;
        };
        let contact_id = detail.contact_id.clone();
        let seq = detail.seq.wrapping_add(1);
        if let Some(detail) = &mut self.contacts.detail {
            detail.seq = seq;
            detail.loading = true;
            detail.error = None;
        }
        cx.spawn(async move |this, cx| {
            let contact_id_bg = contact_id.clone();
            let result = cx
                .background_spawn(async move { hub.get_contact(&account, &contact_id_bg) })
                .await;
            let _ = this.update(cx, |this, cx| {
                let Some(detail) = &mut this.contacts.detail else {
                    return;
                };
                if detail.seq != seq || detail.contact_id != contact_id {
                    return;
                }
                detail.loading = false;
                match result {
                    Ok(profile) => {
                        if detail.remark == detail.saved_remark {
                            detail.remark = profile.remark.clone().unwrap_or_default();
                            detail.saved_remark = detail.remark.clone();
                            detail.remark_sync_pending = true;
                        }
                        if profile.privacy_pending != Some(true)
                            && is_privacy_sync_wait_status(detail.status.as_deref())
                        {
                            detail.status = None;
                            detail.status_failed = false;
                        }
                        detail.profile = Some(profile);
                        detail.error = None;
                    }
                    Err(error) => {
                        detail.error = Some(trf!(
                            "Could not read contact: {}",
                            user_error_detail(&error)
                        ));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn contact_remark_changed(&mut self, cx: &mut Context<Self>) {
        let value = self.contact_remark_input.read(cx).value().to_string();
        let Some(detail) = &mut self.contacts.detail else {
            return;
        };
        detail.remark = value;
        detail.remark_edit_seq = detail.remark_edit_seq.wrapping_add(1);
        let edit_seq = detail.remark_edit_seq;
        cx.spawn(async move |this, cx| {
            smol::Timer::after(Duration::from_millis(800)).await;
            let _ = this.update(cx, |this, cx| {
                let matches = this
                    .contacts
                    .detail
                    .as_ref()
                    .is_some_and(|detail| detail.remark_edit_seq == edit_seq);
                if matches {
                    this.save_contact_remark(cx);
                }
            });
        })
        .detach();
    }

    pub(super) fn save_contact_remark_now(&mut self, cx: &mut Context<Self>) {
        if let Some(detail) = &mut self.contacts.detail {
            detail.remark_edit_seq = detail.remark_edit_seq.wrapping_add(1);
            detail.remark = self.contact_remark_input.read(cx).value().to_string();
        }
        self.save_contact_remark(cx);
    }

    fn save_contact_remark(&mut self, cx: &mut Context<Self>) {
        let Some(detail) = &mut self.contacts.detail else {
            return;
        };
        if detail.saving_remark || detail.removed {
            return;
        }
        let next = detail.remark.trim().to_owned();
        if next == detail.saved_remark.trim() {
            return;
        }
        if next.len() > 256 {
            detail.status_failed = true;
            detail.status = Some(i18n::t("Remark must be at most 256 bytes"));
            cx.notify();
            return;
        }
        let Some(profile) = detail.profile.as_ref() else {
            return;
        };
        if !matches!(profile.privacy_version.as_deref(), Some(version) if !version.is_empty()) {
            detail.status_failed = true;
            detail.status = Some(privacy_version_hint());
            cx.notify();
            return;
        }
        let version = profile.privacy_version.clone().unwrap_or_default();
        let contact_id = detail.contact_id.clone();
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            return;
        };
        detail.saving_remark = true;
        detail.status_failed = false;
        detail.status = Some(i18n::t("Saving remark…"));
        cx.notify();
        let contact_id_for_task = contact_id.clone();
        let next_for_task = next.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let remark = if next_for_task.is_empty() {
                        None
                    } else {
                        Some(next_for_task.as_str())
                    };
                    let operation = hub.update_contact(
                        &account,
                        &contact_id_for_task,
                        &version,
                        Some(remark),
                        None,
                    )?;
                    Ok::<_, anyhow::Error>(tasks::wait_operation(
                        &hub,
                        &account,
                        operation,
                        Duration::from_millis(1500),
                        Duration::from_secs(120),
                        || false,
                    ))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Some(detail) = &mut this.contacts.detail
                    && detail.contact_id == contact_id
                {
                    detail.saving_remark = false;
                    match &result {
                        Ok(wait) if wait.terminal && wait.operation.state == "succeeded" => {
                            detail.saved_remark = next.clone();
                            detail.status_failed = false;
                            detail.status = Some(i18n::t("Remark saved"));
                            this.trace(serde_json::json!({
                                "event": "contact.remark.saved",
                                "id": contact_id,
                            }));
                        }
                        Ok(wait) => {
                            detail.status_failed = true;
                            detail.status = Some(if wait.terminal {
                                operation_failure_message(&wait.operation.state).to_owned()
                            } else {
                                i18n::t("Remark save did not finish")
                            });
                        }
                        Err(error) => {
                            detail.status_failed = true;
                            detail.status =
                                Some(trf!("Could not save remark: {}", user_error_detail(error)));
                        }
                    }
                }
                if result
                    .as_ref()
                    .is_ok_and(|wait| wait.terminal && wait.operation.state == "succeeded")
                {
                    this.load_contact_profile(cx);
                    this.load_contacts_directory(true, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn change_contact_privacy(&mut self, patch: PrivacyPatch, cx: &mut Context<Self>) {
        let Some(detail) = &mut self.contacts.detail else {
            return;
        };
        if detail.saving_privacy || detail.removed {
            return;
        }
        let Some(profile) = detail.profile.as_mut() else {
            return;
        };
        if !matches!(profile.privacy_version.as_deref(), Some(version) if !version.is_empty()) {
            detail.status_failed = true;
            detail.status = Some(privacy_version_hint());
            cx.notify();
            return;
        }
        let mut next = profile.privacy.clone().unwrap_or_default();
        match patch {
            PrivacyPatch::ChatsOnly(value) => next.chats_only = value,
            PrivacyPatch::HideMyPosts(value) => next.hide_my_posts = value,
            PrivacyPatch::HideTheirPosts(value) => next.hide_their_posts = value,
        }
        let expected = profile.privacy.clone().unwrap_or_default();
        if expected == next {
            return;
        }
        profile.privacy = Some(next.clone());
        detail.saving_privacy = true;
        detail.status_failed = false;
        detail.status = Some(i18n::t("Saving relationship privacy…"));
        let contact_id = detail.contact_id.clone();
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            return;
        };
        cx.notify();
        let contact_id_for_task = contact_id.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    // One fresh read and retry keeps the user's choice when
                    // another device moved the version.
                    let mut last_error = None;
                    let mut last_state = String::new();
                    for attempt in 0..2 {
                        let profile = match hub.get_contact(&account, &contact_id_for_task) {
                            Ok(profile) => profile,
                            Err(error) => {
                                return Err(error);
                            }
                        };
                        let Some(version) = profile
                            .privacy_version
                            .filter(|version| !version.is_empty())
                        else {
                            anyhow::bail!("contact_privacy_unresolved");
                        };
                        match hub.update_contact(
                            &account,
                            &contact_id_for_task,
                            &version,
                            None,
                            Some(&next),
                        ) {
                            Ok(operation) => {
                                let wait = tasks::wait_operation(
                                    &hub,
                                    &account,
                                    operation,
                                    Duration::from_millis(1500),
                                    Duration::from_secs(120),
                                    || false,
                                );
                                last_state = wait.operation.state.clone();
                                if wait.terminal && last_state == "succeeded" {
                                    return Ok(wait);
                                }
                                if last_state == "needs_review" || !wait.terminal {
                                    last_error = None;
                                    break;
                                }
                            }
                            Err(error) => {
                                last_error = Some(error);
                                if attempt == 0 {
                                    continue;
                                }
                            }
                        }
                    }
                    if let Some(error) = last_error {
                        return Err(error);
                    }
                    anyhow::bail!("privacy operation ended in state {last_state}")
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                let (ok, raw_error, message) = match result {
                    Ok(_) => (true, String::new(), String::new()),
                    Err(error) => (false, format!("{error:#}"), user_error_detail(&error)),
                };
                if let Some(detail) = &mut this.contacts.detail
                    && detail.contact_id == contact_id
                {
                    detail.saving_privacy = false;
                    if ok {
                        detail.status_failed = false;
                        detail.status = Some(i18n::t(PRIVACY_SYNC_WAIT_STATUS));
                    } else {
                        detail.status_failed = true;
                        detail.status = Some(if raw_error.contains("needs_review") {
                            i18n::t("Outcome unknown. Refresh before retrying.")
                        } else if raw_error.contains("contact_privacy_unresolved") {
                            privacy_hint("contact_privacy_unresolved")
                        } else {
                            trf!("Could not save privacy: {}", message)
                        });
                    }
                }
                if ok {
                    this.trace(serde_json::json!({
                        "event": "contact.privacy.saved",
                        "id": contact_id,
                    }));
                    this.load_contact_profile(cx);
                    this.load_contacts_directory(true, cx);
                    this.watch_privacy_pending(contact_id, cx);
                } else {
                    this.trace(serde_json::json!({
                        "event": "contact.privacy.error",
                        "id": contact_id,
                        "error": raw_error,
                    }));
                    this.load_contact_profile(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn watch_privacy_pending(&mut self, contact_id: String, cx: &mut Context<Self>) {
        let Some(hub) = self.hub.clone() else {
            return;
        };
        let Some(account) = self.state.account.clone() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            for _ in 0..5 {
                smol::Timer::after(Duration::from_secs(2)).await;
                let id_bg = contact_id.clone();
                let account_bg = account.clone();
                let hub_bg = hub.clone();
                let result = cx
                    .background_spawn(async move { hub_bg.get_contact(&account_bg, &id_bg) })
                    .await;
                let Ok(profile) = result else {
                    return;
                };
                let pending = profile.privacy_pending == Some(true);
                let _ = this.update(cx, |this, cx| {
                    if let Some(detail) = &mut this.contacts.detail
                        && detail.contact_id == contact_id
                    {
                        // Keep the card fresh while the privacy sync settles,
                        // without overwriting an unsaved remark edit.
                        detail.profile = Some(profile.clone());
                        if detail.remark == detail.saved_remark {
                            detail.remark = profile.remark.clone().unwrap_or_default();
                            detail.saved_remark = detail.remark.clone();
                            detail.remark_sync_pending = true;
                        }
                        if !pending && is_privacy_sync_wait_status(detail.status.as_deref()) {
                            detail.status = None;
                            detail.status_failed = false;
                        }
                    }
                    cx.notify();
                });
                if !pending {
                    return;
                }
            }
        })
        .detach();
    }

    pub(super) fn confirm_remove_contact(&mut self, cx: &mut Context<Self>) {
        if let Some(detail) = &mut self.contacts.detail {
            detail.confirm_remove = true;
        }
        cx.notify();
    }

    pub(super) fn cancel_remove_contact(&mut self, cx: &mut Context<Self>) {
        if let Some(detail) = &mut self.contacts.detail {
            detail.confirm_remove = false;
        }
        cx.notify();
    }

    pub(super) fn remove_contact(&mut self, cx: &mut Context<Self>) {
        let Some(detail) = &mut self.contacts.detail else {
            return;
        };
        if detail.removing || detail.removed {
            return;
        }
        let contact_id = detail.contact_id.clone();
        detail.removing = true;
        detail.confirm_remove = false;
        detail.status_failed = false;
        detail.status = Some(i18n::t("Removing contact…"));
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            return;
        };
        cx.notify();
        let contact_id_for_task = contact_id.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let operation = hub.remove_contact(&account, &contact_id_for_task)?;
                    Ok::<_, anyhow::Error>(tasks::wait_operation(
                        &hub,
                        &account,
                        operation,
                        Duration::from_millis(1500),
                        Duration::from_secs(120),
                        || false,
                    ))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Some(detail) = &mut this.contacts.detail
                    && detail.contact_id == contact_id
                {
                    detail.removing = false;
                    match &result {
                        Ok(wait) if wait.terminal && wait.operation.state == "succeeded" => {
                            detail.removed = true;
                            detail.status_failed = false;
                            detail.status = Some(i18n::t("Contact removed. Chat history is kept."));
                            this.trace(serde_json::json!({
                                "event": "contact.removed",
                                "id": contact_id,
                            }));
                        }
                        Ok(wait) => {
                            detail.status_failed = true;
                            detail.status = Some(if wait.terminal {
                                operation_failure_message(&wait.operation.state).to_owned()
                            } else {
                                i18n::t("Contact removal did not finish")
                            });
                        }
                        Err(error) => {
                            detail.status_failed = true;
                            detail.status = Some(trf!(
                                "Could not remove contact: {}",
                                user_error_detail(error)
                            ));
                        }
                    }
                }
                if result
                    .as_ref()
                    .is_ok_and(|wait| wait.terminal && wait.operation.state == "succeeded")
                {
                    this.load_contacts_directory(true, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn sync_pending_contact_inputs(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(detail) = &mut self.contacts.detail else {
            return;
        };
        if !detail.remark_sync_pending {
            return;
        }
        detail.remark_sync_pending = false;
        let remark = detail.remark.clone();
        self.contact_remark_input.update(cx, |state, cx| {
            state.set_value(remark, window, cx);
        });
    }

    pub(super) fn render_contacts(
        &mut self,
        workspace_width: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let list_width = chat_workspace_layout_with_threads(
            workspace_width,
            false,
            false,
            self.ui_settings.thread_list_width,
        )
        .threads_width;
        let query = self
            .contacts_search_input
            .read(cx)
            .value()
            .trim()
            .to_lowercase();
        let counts = openim_counts(&self.contacts.contacts);
        let known_names: HashMap<String, String> = self.contact_names_cache();
        let avatar_account = self.state.account.clone();
        let mut avatar_peers = HashSet::new();
        if query.is_empty() {
            for (key, items) in [
                ("personal", personal_contacts(&self.contacts.contacts)),
                ("official", official_contacts(&self.contacts.contacts)),
                ("service", service_contacts(&self.contacts.contacts)),
                ("wecom", wecom_contacts(&self.contacts.contacts)),
                ("system", system_contacts(&self.contacts.contacts)),
            ] {
                if self.contacts.expanded.contains(key) {
                    avatar_peers.extend(items.into_iter().map(contact_peer));
                }
            }
        } else {
            avatar_peers.extend(
                self.contacts
                    .contacts
                    .iter()
                    .filter(|contact| contact_matches(contact, &query, &counts, &known_names))
                    .map(contact_peer),
            );
        }
        if let Some(account_id) = avatar_account {
            for peer in avatar_peers {
                self.load_avatar(account_id.clone(), peer, cx);
            }
        }
        let search_results: Vec<&Contact> = if query.is_empty() {
            Vec::new()
        } else {
            let mut result: Vec<&Contact> = self
                .contacts
                .contacts
                .iter()
                .filter(|contact| contact_matches(contact, &query, &counts, &known_names))
                .collect();
            result.sort_by_key(|contact| contact_display_name(contact, &counts).to_lowercase());
            result
        };
        let personal_count = personal_contacts(&self.contacts.contacts).len();
        let sync_status = self.contacts.sync_status.clone();
        let sync_failed = self.contacts.sync_failed;
        let group_sync_status = self.contacts.group_sync_status.clone();
        let group_sync_failed = self.contacts.group_sync_failed;
        let error = self.contacts.error.clone();
        let loading = self.contacts.loading;

        let header = v_flex()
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
                                    .child(i18n::t("Contacts")),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(theme::muted_soft())
                                    .child(personal_count.to_string()),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap(px(2.))
                            .child(
                                Button::new("contacts-sync")
                                    .icon(IconName::RefreshCw)
                                    .ghost()
                                    .size(px(30.))
                                    .rounded(px(9.))
                                    .tooltip(if self.contacts.syncing {
                                        i18n::t("Syncing contacts…")
                                    } else {
                                        i18n::t("Sync contacts")
                                    })
                                    .text_color(theme::muted())
                                    .on_click(cx.listener(|this, _, _, cx| this.sync_contacts(cx))),
                            )
                            .child(
                                Button::new("groups-sync")
                                    .icon(IconName::Users)
                                    .ghost()
                                    .size(px(30.))
                                    .rounded(px(9.))
                                    .tooltip(if self.contacts.syncing_groups {
                                        i18n::t("Syncing groups…")
                                    } else {
                                        i18n::t("Sync groups")
                                    })
                                    .text_color(theme::muted())
                                    .on_click(cx.listener(|this, _, _, cx| this.sync_groups(cx))),
                            ),
                    ),
            )
            .child(
                h_flex()
                    .gap(px(6.))
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w(px(0.))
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
                                Input::new(&self.contacts_search_input)
                                    .appearance(false)
                                    .bordered(false)
                                    .flex_1(),
                            ),
                    )
                    .child({
                        let button = Button::new("contacts-discover")
                            .icon(IconName::Search)
                            .outline()
                            .rounded(px(10.))
                            .h(px(34.))
                            .tooltip(i18n::t("Find"))
                            .on_click(cx.listener(|this, _, _, cx| this.discover_contact(cx)));
                        if contacts_find_shows_label(list_width) {
                            button.label(if self.contacts.discovering {
                                i18n::t("Searching…")
                            } else {
                                i18n::t("Find")
                            })
                        } else {
                            button
                        }
                    }),
            )
            .when_some(sync_status, |this, status| {
                this.child(
                    div()
                        .text_size(px(11.))
                        .text_color(if sync_failed {
                            theme::danger_text()
                        } else {
                            theme::muted_soft()
                        })
                        .child(status),
                )
            })
            .when_some(group_sync_status, |this, status| {
                this.child(
                    div()
                        .text_size(px(11.))
                        .text_color(if group_sync_failed {
                            theme::danger_text()
                        } else {
                            theme::muted_soft()
                        })
                        .child(status),
                )
            })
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
                            Button::new("contacts-retry")
                                .label(i18n::t("Retry"))
                                .outline()
                                .xsmall()
                                .rounded(px(8.))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.load_contacts_directory(true, cx)
                                })),
                        ),
                )
            });

        let list_column = div()
            .w(px(list_width))
            .flex()
            .flex_col()
            .border_r_1()
            .border_color(theme::border())
            .bg(theme::panel())
            .min_h(px(0.))
            .child(header)
            .child(
                div()
                    .id("contacts-list")
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scrollbar()
                    .pt(px(2.))
                    .pb(px(12.))
                    .flex()
                    .flex_col()
                    .when(loading && self.contacts.contacts.is_empty(), |this| {
                        this.child(
                            div()
                                .px(px(14.))
                                .py(px(12.))
                                .text_size(px(12.))
                                .text_color(theme::muted())
                                .child(Label::new(i18n::t("Loading contacts…"))),
                        )
                    })
                    .when(query.is_empty(), |this| {
                        this.child(
                            h_flex()
                                .id("contacts-list-groups")
                                .w_full()
                                .px(px(12.))
                                .py(px(10.))
                                .gap(px(10.))
                                .cursor_pointer()
                                .hover(|style| style.bg(theme::panel_hover()))
                                .child(
                                    div()
                                        .size(px(LIST_AVATAR_SIZE))
                                        .flex_shrink_0()
                                        .rounded(px(avatar_radius(LIST_AVATAR_SIZE)))
                                        .bg(theme::panel_soft())
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(
                                            Icon::new(IconName::Users)
                                                .size(px(18.))
                                                .text_color(theme::muted()),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .truncate()
                                        .text_size(px(15.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme::text())
                                        .child(i18n::t("Group chats")),
                                )
                                .on_click(cx.listener(|this, _, _, cx| this.list_groups(cx))),
                        )
                    })
                    .children(self.render_contact_rows(
                        &query,
                        &search_results,
                        &counts,
                        cx,
                    ))
                    .when(query.is_empty() && self.contacts.loaded && self.contacts.contacts.is_empty(), |this| {
                        this.child(
                            div()
                                .px(px(14.))
                                .py(px(12.))
                                .text_size(px(12.))
                                .text_color(theme::muted())
                                .child(Label::new(
                                    i18n::t("No contacts yet. Sync contacts, or type a WeChat ID and press Enter to chat."),
                                )),
                        )
                    })
                    .when(!query.is_empty() && search_results.is_empty(), |this| {
                        this.child(
                            div()
                                .px(px(14.))
                                .py(px(12.))
                                .text_size(px(12.))
                                .text_color(theme::muted())
                                .child(Label::new(
                                    i18n::t("No matching contacts. Press Enter to chat with this ID, or use Find."),
                                )),
                        )
                    })
                    .when_some(
                        (!self.groups.group_list.is_empty()).then(|| self.groups.group_list.clone()),
                        |this, groups| {
                            this.child(
                                v_flex()
                                    .pt(px(8.))
                                    .child(
                                        div()
                                            .px(px(12.))
                                            .pt(px(8.))
                                            .pb(px(4.))
                                            .text_size(px(11.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme::muted_soft())
                                            .child(trf!("Groups · {}", groups.len())),
                                    )
                                    .children(groups.into_iter().map(|group| {
                                        let id = group.room_id.clone();
                                        let label = group
                                            .display_name
                                            .clone()
                                            .filter(|name| !name.trim().is_empty())
                                            .unwrap_or_else(|| group.id.clone());
                                        let click_id = id.clone();
                                        h_flex()
                                            .id(SharedString::from(format!("group-{id}")))
                                            .w_full()
                                            .px(px(12.))
                                            .py(px(10.))
                                            .gap(px(10.))
                                            .cursor_pointer()
                                            .hover(|style| style.bg(theme::panel_hover()))
                                            .child(
                                                div()
                                                    .size(px(LIST_AVATAR_SIZE))
                                                    .flex_shrink_0()
                                                    .rounded(px(avatar_radius(LIST_AVATAR_SIZE)))
                                                    .bg(theme::panel_soft())
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .child(
                                                        Icon::new(IconName::Users)
                                                            .size(px(18.))
                                                            .text_color(theme::muted()),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w(px(0.))
                                                    .truncate()
                                                    .text_size(px(15.))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(theme::text())
                                                    .child(label),
                                            )
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.start_chat_by_id(&click_id, cx)
                                            }))
                                    })),
                            )
                        },
                    )
                    .when_some(self.groups.group_list_error.clone(), |this, error| {
                        this.child(
                            div()
                                .px(px(12.))
                                .py(px(8.))
                                .text_size(px(11.5))
                                .text_color(theme::danger_text())
                                .child(error),
                        )
                    }),
            )
            .when(!query.is_empty(), |this| {
                this.child(
                    div()
                        .p(px(8.))
                        .border_t_1()
                        .border_color(theme::border())
                        .child(
                            Button::new("contacts-start-query")
                                .label(trf!("Chat with \"{}\" by ID", query))
                                .primary()
                                .w_full()
                                .justify_center()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.start_chat_with_query(cx)
                                })),
                        ),
                )
            });

        let discovery_panel: Option<AnyElement> = (self.contacts.discovery.is_some()
            || self.contacts.discovering
            || self.contacts.discovery_error.is_some())
        .then(|| self.render_contact_discovery(cx).into_any_element());

        div()
            .flex_1()
            .min_h(px(0.))
            .flex()
            .flex_row()
            .bg(theme::background())
            .child(list_column)
            .when_some(discovery_panel, |this, panel| this.child(panel))
    }

    fn contact_names_cache(&self) -> HashMap<String, String> {
        self.contacts
            .contacts
            .iter()
            .map(|contact| (contact_peer(contact), contact_name(contact)))
            .collect()
    }

    fn render_contact_rows(
        &self,
        query: &str,
        search_results: &[&Contact],
        counts: &HashMap<String, usize>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        if !query.is_empty() {
            return search_results
                .iter()
                .map(|contact| self.render_contact_row(contact, counts, cx))
                .collect();
        }
        let groups = [
            (
                "personal",
                i18n::t("Personal"),
                personal_contacts(&self.contacts.contacts),
            ),
            (
                "official",
                i18n::t("Official accounts"),
                official_contacts(&self.contacts.contacts),
            ),
            (
                "service",
                i18n::t("Service accounts"),
                service_contacts(&self.contacts.contacts),
            ),
            (
                "wecom",
                i18n::t("WeCom contacts"),
                wecom_contacts(&self.contacts.contacts),
            ),
            (
                "system",
                i18n::t("System accounts"),
                system_contacts(&self.contacts.contacts),
            ),
        ];
        let mut rows = Vec::new();
        for (key, label, mut items) in groups {
            if items.is_empty() {
                continue;
            }
            items.sort_by_key(|contact| contact_name(contact).to_lowercase());
            let expanded = self.contacts.expanded.contains(key);
            let key_owned = key.to_owned();
            rows.push(
                h_flex()
                    .id(SharedString::from(format!("contact-group-{key}")))
                    .w_full()
                    .px(px(12.))
                    .py(px(8.))
                    .gap(px(6.))
                    .cursor_pointer()
                    .hover(|style| style.bg(theme::panel_hover()))
                    .text_size(px(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::muted())
                    .child(
                        Icon::new(if expanded {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .size(px(12.))
                        .text_color(theme::muted_soft()),
                    )
                    .child(label)
                    .child(
                        div()
                            .text_size(px(11.))
                            .font_weight(FontWeight::NORMAL)
                            .text_color(theme::muted_soft())
                            .child(items.len().to_string()),
                    )
                    .on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.toggle_contact_group(&key_owned, cx)
                        }),
                    )
                    .into_any_element(),
            );
            if expanded {
                for contact in items {
                    rows.push(self.render_contact_row(contact, counts, cx));
                }
            }
        }
        rows
    }

    fn render_contact_row(
        &self,
        contact: &Contact,
        counts: &HashMap<String, usize>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let contact = contact.clone();
        let name = contact_display_name(&contact, counts);
        let peer = contact_peer(&contact);
        let contact_for_chat = contact.clone();
        let avatar_identity = self
            .state
            .account
            .as_ref()
            .map(|account_id| (account_id.clone(), peer.clone()));
        h_flex()
            .id(SharedString::from(format!("contact-{peer}")))
            .w_full()
            .px(px(12.))
            .py(px(10.))
            .gap(px(10.))
            .cursor_pointer()
            .hover(|style| style.bg(theme::panel_hover()))
            .child(self.render_avatar(avatar_identity.as_ref(), &name, LIST_AVATAR_SIZE, 15.))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .truncate()
                    .text_size(px(15.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::text())
                    .child(name),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.start_chat_with_contact(&contact_for_chat, cx)
            }))
            .into_any_element()
    }

    pub(super) fn render_contact_profile_panel(
        &self,
        width: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(detail) = self.contacts.detail.clone() else {
            return div().into_any_element();
        };
        v_flex()
            .w(px(width))
            .h_full()
            .flex_shrink_0()
            .min_h(px(0.))
            .overflow_hidden()
            .border_l_1()
            .border_color(theme::border())
            .bg(theme::background())
            .child(self.render_contact_detail(&detail, cx))
            .into_any_element()
    }

    fn render_contact_detail(
        &self,
        detail: &ContactDetailState,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let view = cx.entity();
        let profile = detail.profile.clone();
        let name = profile
            .as_ref()
            .map(contact_name)
            .unwrap_or_else(|| detail.contact_id.clone());
        let avatar_identity = self
            .state
            .account
            .as_ref()
            .map(|account_id| (account_id.clone(), detail.contact_id.clone()));
        let privacy = profile
            .as_ref()
            .and_then(|profile| profile.privacy.clone())
            .unwrap_or_default();
        let privacy_version_ready = profile.as_ref().is_some_and(|profile| {
            matches!(profile.privacy_version.as_deref(), Some(version) if !version.is_empty())
        });
        let privacy_editable = privacy_version_ready
            && profile
                .as_ref()
                .is_some_and(|profile| profile.privacy_unavailable.is_none())
            && !detail.removed;
        let privacy_controls_enabled = privacy_editable && !detail.saving_privacy;
        let chats_only_privacy = privacy.chats_only;
        let hide_my_posts_privacy = privacy.hide_my_posts;
        let hide_their_posts_privacy = privacy.hide_their_posts;
        let removed = detail.removed;
        let in_progress = detail.saving_remark || detail.saving_privacy || detail.removing;
        let busy = in_progress || detail.removed;
        let remark_disabled = busy || !privacy_version_ready;
        let remark_input_disabled = !privacy_version_ready || detail.removing || detail.removed;
        let remark_changed = detail.remark.trim() != detail.saved_remark.trim();
        let is_self = self
            .state
            .account_summary
            .as_ref()
            .and_then(|summary| summary.own_username.as_deref())
            .is_some_and(|own| !own.trim().is_empty() && own.trim() == detail.contact_id);
        let remark_pending =
            profile.as_ref().and_then(|profile| profile.remark_pending) == Some(true);
        let privacy_pending =
            profile.as_ref().and_then(|profile| profile.privacy_pending) == Some(true);
        let remark_hint = if remark_pending {
            i18n::t("Waiting for WeChat to save the remark…")
        } else if !privacy_version_ready && !busy {
            privacy_version_hint()
        } else if remark_changed {
            i18n::t("Saves automatically after you stop typing")
        } else {
            i18n::t("Only you can see the remark")
        };
        let remark_hint_tone = if remark_pending {
            theme::accent()
        } else if !privacy_version_ready && !busy {
            theme::warning_text()
        } else {
            theme::muted()
        };
        let privacy_wait_message = i18n::t(PRIVACY_SYNC_WAIT_STATUS);
        let status_is_privacy_wait =
            detail.status.as_deref() == Some(privacy_wait_message.as_str());
        let privacy_not_ready = profile.as_ref().is_some_and(|profile| {
            !privacy_version_ready
                && profile.privacy_unavailable.is_none()
                && profile.local_type.is_none()
        });
        let privacy_notice: Option<(bool, String, Hsla)> = if detail.saving_privacy {
            Some((
                true,
                i18n::t("Saving relationship privacy…"),
                theme::accent(),
            ))
        } else if let Some(code) = profile.as_ref().and_then(|profile| {
            profile
                .privacy_unavailable
                .as_deref()
                .filter(|code| !code.is_empty())
        }) {
            Some((false, privacy_hint(code), theme::muted()))
        } else if privacy_pending {
            Some((
                true,
                i18n::t("Waiting for the saved privacy setting to sync…"),
                theme::accent(),
            ))
        } else if privacy_not_ready {
            Some((false, privacy_unavailable_hint(), theme::muted()))
        } else if profile.is_some() && !removed && !privacy_editable {
            Some((false, privacy_version_hint(), theme::muted()))
        } else {
            None
        };
        let hero = div()
            .relative()
            .w_full()
            .overflow_hidden()
            .rounded(px(18.))
            .border_1()
            .border_color(theme::accent_alpha(0.18))
            .bg(linear_gradient(
                120.,
                linear_color_stop(theme::accent_soft(), 0.),
                linear_color_stop(theme::panel(), 0.72),
            ))
            .shadow_sm()
            .child(
                div()
                    .absolute()
                    .right(px(-42.))
                    .top(px(-62.))
                    .size(px(184.))
                    .rounded_full()
                    .bg(theme::accent_alpha(0.07)),
            )
            .child(
                h_flex()
                    .relative()
                    .w_full()
                    .items_center()
                    .gap(px(16.))
                    .p(px(20.))
                    .child(self.render_avatar(avatar_identity.as_ref(), &name, 60., 20.))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w(px(0.))
                            .gap(px(5.))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(21.))
                                    .font_weight(FontWeight::BOLD)
                                    .line_height(relative(1.2))
                                    .text_color(theme::text())
                                    .child(name.clone()),
                            )
                            .child(
                                h_flex()
                                    .min_w(px(0.))
                                    .items_center()
                                    .gap(px(6.))
                                    .child(
                                        Icon::new(IconName::ContactRound)
                                            .size(px(13.))
                                            .text_color(theme::muted_soft()),
                                    )
                                    .child(
                                        div()
                                            .min_w(px(0.))
                                            .truncate()
                                            .text_size(px(12.5))
                                            .text_color(theme::muted())
                                            .child(trf!("Contact · {}", detail.contact_id)),
                                    ),
                            ),
                    )
                    .child(
                        Button::new("contact-detail-close")
                            .label(i18n::t("Close"))
                            .icon(IconName::X)
                            .outline()
                            .rounded(px(10.))
                            .on_click(cx.listener(|this, _, _, cx| this.close_contact_detail(cx))),
                    ),
            );
        let loading_card = (detail.loading && profile.is_none()).then(|| {
            contact_detail_card()
                .items_center()
                .justify_center()
                .gap(px(10.))
                .px(px(20.))
                .py(px(26.))
                .child(Spinner::new().small().color(theme::muted()))
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(theme::muted())
                        .child(i18n::t("Loading contact profile…")),
                )
        });

        let error_card = detail.error.clone().map(|error| {
            h_flex()
                .w_full()
                .items_center()
                .gap(px(12.))
                .p(px(14.))
                .rounded(px(14.))
                .border_1()
                .border_color(theme::with_alpha(0xf87171, 0.24))
                .bg(theme::with_alpha(0xf87171, 0.08))
                .child(
                    Icon::new(IconName::CircleAlert)
                        .size(px(18.))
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
                    Button::new("contact-detail-retry")
                        .label(i18n::t("Retry"))
                        .icon(IconName::RefreshCw)
                        .outline()
                        .rounded(px(10.))
                        .on_click(cx.listener(|this, _, _, cx| this.load_contact_profile(cx))),
                )
        });

        let self_notice = is_self.then(|| {
            h_flex()
                .w_full()
                .items_center()
                .gap(px(10.))
                .p(px(13.))
                .rounded(px(12.))
                .border_1()
                .border_color(theme::border())
                .bg(theme::panel_soft())
                .child(
                    Icon::new(IconName::Info)
                        .size(px(15.))
                        .text_color(theme::muted()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .text_size(px(12.))
                        .line_height(relative(1.45))
                        .text_color(theme::muted())
                        .child(i18n::t(
                            "This is your own account; its profile cannot be edited here.",
                        )),
                )
        });

        let status_banner = detail
            .status
            .clone()
            .filter(|_| !in_progress && !status_is_privacy_wait)
            .map(|status| {
                let failed = detail.status_failed;
                let (icon, tone, background, border) = if failed {
                    (
                        IconName::CircleAlert,
                        theme::danger_text(),
                        theme::with_alpha(0xf87171, 0.08),
                        theme::with_alpha(0xf87171, 0.24),
                    )
                } else {
                    (
                        IconName::CircleCheck,
                        theme::success_text(),
                        theme::with_alpha(0x34d399, 0.08),
                        theme::with_alpha(0x34d399, 0.24),
                    )
                };
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(10.))
                    .px(px(14.))
                    .py(px(12.))
                    .rounded(px(12.))
                    .border_1()
                    .border_color(border)
                    .bg(background)
                    .child(Icon::new(icon).size(px(16.)).text_color(tone))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_size(px(12.5))
                            .line_height(relative(1.45))
                            .text_color(tone)
                            .child(status),
                    )
            });

        let profile_card = profile.as_ref().map(|profile| {
            let lines = [
                (
                    IconName::UserRound,
                    i18n::t("Nickname"),
                    profile
                        .nickname
                        .clone()
                        .filter(|value| !value.trim().is_empty())
                        .unwrap_or_else(|| "—".into()),
                ),
                (
                    IconName::Tag,
                    i18n::t("Alias"),
                    profile
                        .alias
                        .clone()
                        .filter(|value| !value.trim().is_empty())
                        .unwrap_or_else(|| "—".into()),
                ),
                (
                    IconName::IdCard,
                    i18n::t("Username"),
                    if profile.username.trim().is_empty() {
                        profile.id.clone()
                    } else {
                        profile.username.clone()
                    },
                ),
            ];
            contact_detail_card()
                .gap(px(14.))
                .p(px(20.))
                .child(contact_detail_section_header(
                    IconName::ContactRound,
                    i18n::t("Contact profile"),
                ))
                .child(
                    v_flex()
                        .w_full()
                        .overflow_hidden()
                        .rounded(px(12.))
                        .border_1()
                        .border_color(theme::border())
                        .bg(theme::panel_soft())
                        .children(lines.into_iter().enumerate().map(
                            |(index, (icon, label, value))| {
                                let missing = value == "—";
                                h_flex()
                                    .id(SharedString::from(format!("contact-line-{index}")))
                                    .w_full()
                                    .items_center()
                                    .gap(px(12.))
                                    .px(px(14.))
                                    .py(px(11.))
                                    .when(index > 0, |this| {
                                        this.border_t_1().border_color(theme::border())
                                    })
                                    .child(
                                        div()
                                            .size(px(28.))
                                            .flex_shrink_0()
                                            .rounded(px(8.))
                                            .border_1()
                                            .border_color(theme::border())
                                            .bg(theme::panel_elevated())
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(
                                                Icon::new(icon)
                                                    .size(px(14.))
                                                    .text_color(theme::muted()),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .w(px(84.))
                                            .flex_shrink_0()
                                            .text_size(px(12.))
                                            .text_color(theme::muted())
                                            .child(label),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(px(0.))
                                            .truncate()
                                            .text_size(px(13.5))
                                            .font_weight(if missing {
                                                FontWeight::NORMAL
                                            } else {
                                                FontWeight::MEDIUM
                                            })
                                            .text_color(if missing {
                                                theme::muted_soft()
                                            } else {
                                                theme::text()
                                            })
                                            .child(value),
                                    )
                            },
                        )),
                )
        });

        let remark_card = profile.as_ref().map(|_| {
            let can_save = remark_changed && !remark_disabled;
            let save_disabled = remark_disabled || !remark_changed;
            contact_detail_card()
                .gap(px(14.))
                .p(px(20.))
                .child(contact_detail_section_header(
                    IconName::SquarePen,
                    i18n::t("Remark"),
                ))
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap(px(10.))
                        .child(
                            Input::new(&self.contact_remark_input)
                                .disabled(remark_input_disabled)
                                .flex_1(),
                        )
                        .child(
                            Button::new("contact-remark-save")
                                .label(if detail.saving_remark {
                                    i18n::t("Saving…")
                                } else {
                                    i18n::t("Save remark")
                                })
                                .icon(IconName::Save)
                                .loading(detail.saving_remark)
                                .when(can_save, |this| this.primary())
                                .when(!can_save, |this| this.outline())
                                .rounded(px(10.))
                                .disabled(save_disabled)
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.save_contact_remark_now(cx)),
                                ),
                        ),
                )
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap(px(6.))
                        .when(remark_pending, |this| {
                            this.child(Spinner::new().small().color(theme::accent()))
                        })
                        .when(!remark_pending, |this| {
                            this.child(
                                Icon::new(IconName::Info)
                                    .size(px(12.))
                                    .text_color(theme::muted_soft()),
                            )
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .text_size(px(11.5))
                                .line_height(relative(1.4))
                                .text_color(remark_hint_tone)
                                .child(remark_hint),
                        ),
                )
        });

        let privacy_card = profile.as_ref().map(|_| {
            let hide_my_view = view.clone();
            let hide_their_view = view.clone();
            let all_selected = !chats_only_privacy;
            let chats_selected = chats_only_privacy;
            let mode_label = if chats_selected {
                i18n::t("Chats only")
            } else {
                i18n::t("All visible")
            };
            contact_detail_card()
                .gap(px(14.))
                .p(px(20.))
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap(px(12.))
                        .child(contact_detail_section_header(
                            IconName::Shield,
                            i18n::t("Relationship privacy"),
                        ))
                        .when(privacy_editable, |this| {
                            this.child(
                                h_flex()
                                    .flex_shrink_0()
                                    .items_center()
                                    .gap(px(6.))
                                    .px(px(9.))
                                    .py(px(4.))
                                    .rounded_full()
                                    .border_1()
                                    .border_color(theme::border())
                                    .bg(theme::panel_soft())
                                    .child(div().size(px(6.)).rounded_full().bg(theme::accent()))
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme::text_soft())
                                            .child(mode_label),
                                    ),
                            )
                        }),
                )
                .child(
                    h_flex()
                        .w_full()
                        .gap(px(4.))
                        .p(px(4.))
                        .rounded(px(13.))
                        .border_1()
                        .border_color(theme::border())
                        .bg(theme::panel_soft())
                        .child(
                            Button::new("contact-privacy-all")
                                .label(i18n::t("All visible"))
                                .ghost()
                                .selected(all_selected)
                                .aria_selected(all_selected)
                                .when(all_selected, |this| {
                                    this.icon(IconName::Check)
                                        .bg(theme::accent_soft())
                                        .text_color(theme::accent())
                                        .shadow_xs()
                                })
                                .rounded(px(9.))
                                .h(px(36.))
                                .flex_1()
                                .min_w(px(0.))
                                .justify_center()
                                .disabled(!privacy_controls_enabled)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if privacy_controls_enabled {
                                        this.change_contact_privacy(
                                            PrivacyPatch::ChatsOnly(false),
                                            cx,
                                        )
                                    }
                                })),
                        )
                        .child(
                            Button::new("contact-privacy-chats")
                                .label(i18n::t("Chats only"))
                                .ghost()
                                .selected(chats_selected)
                                .aria_selected(chats_selected)
                                .when(chats_selected, |this| {
                                    this.icon(IconName::Check)
                                        .bg(theme::accent_soft())
                                        .text_color(theme::accent())
                                        .shadow_xs()
                                })
                                .rounded(px(9.))
                                .h(px(36.))
                                .flex_1()
                                .min_w(px(0.))
                                .justify_center()
                                .disabled(!privacy_controls_enabled)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if privacy_controls_enabled {
                                        this.change_contact_privacy(
                                            PrivacyPatch::ChatsOnly(true),
                                            cx,
                                        )
                                    }
                                })),
                        ),
                )
                .when(!chats_only_privacy, |this| {
                    this.child(
                        v_flex()
                            .w_full()
                            .gap(px(8.))
                            .child(contact_detail_toggle_row(
                                "contact-privacy-hide-my",
                                IconName::Lock,
                                i18n::t("Hide my Moments"),
                                i18n::t("This contact will not see your Moments."),
                                hide_my_posts_privacy,
                                !privacy_controls_enabled,
                                move |checked, _, cx| {
                                    let checked = *checked;
                                    if privacy_controls_enabled {
                                        hide_my_view.update(cx, |this, cx| {
                                            this.change_contact_privacy(
                                                PrivacyPatch::HideMyPosts(checked),
                                                cx,
                                            );
                                        });
                                    }
                                },
                            ))
                            .child(contact_detail_toggle_row(
                                "contact-privacy-hide-theirs",
                                IconName::EyeOff,
                                i18n::t("Hide their Moments"),
                                i18n::t("You will not see this contact's Moments."),
                                hide_their_posts_privacy,
                                !privacy_controls_enabled,
                                move |checked, _, cx| {
                                    let checked = *checked;
                                    if privacy_controls_enabled {
                                        hide_their_view.update(cx, |this, cx| {
                                            this.change_contact_privacy(
                                                PrivacyPatch::HideTheirPosts(checked),
                                                cx,
                                            );
                                        });
                                    }
                                },
                            )),
                    )
                })
                .when_some(privacy_notice, |this, (loading, text, tone)| {
                    this.child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .gap(px(8.))
                            .px(px(12.))
                            .py(px(10.))
                            .rounded(px(11.))
                            .border_1()
                            .border_color(theme::border())
                            .bg(theme::panel_soft())
                            .when(loading, |this| {
                                this.child(Spinner::new().small().color(tone))
                            })
                            .when(!loading, |this| {
                                this.child(Icon::new(IconName::Info).size(px(14.)).text_color(tone))
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .text_size(px(11.5))
                                    .line_height(relative(1.45))
                                    .text_color(tone)
                                    .child(text),
                            ),
                    )
                })
        });

        let danger_card = (!is_self).then(|| {
            let card = div()
                .w_full()
                .rounded(px(16.))
                .border_1()
                .border_color(theme::with_alpha(0xf87171, 0.22))
                .bg(theme::with_alpha(0xf87171, 0.06));
            if detail.confirm_remove {
                card.p(px(18.))
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(
                        h_flex()
                            .items_start()
                            .gap(px(10.))
                            .child(
                                Icon::new(IconName::CircleAlert)
                                    .size(px(17.))
                                    .text_color(theme::danger_text()),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .gap(px(2.))
                                    .child(
                                        div()
                                            .text_size(px(13.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme::text())
                                            .child(i18n::t("Danger zone")),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .line_height(relative(1.45))
                                            .text_color(theme::text_soft())
                                            .child(i18n::t(
                                                "Remove this person from your contacts? Chat history is kept.",
                                            )),
                                    ),
                            ),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .justify_end()
                            .gap(px(8.))
                            .child(
                                Button::new("contact-remove-cancel")
                                    .label(i18n::t("Cancel"))
                                    .outline()
                                    .rounded(px(10.))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.cancel_remove_contact(cx)
                                    })),
                            )
                            .child(
                                Button::new("contact-remove-confirm")
                                    .label(if detail.removing {
                                        i18n::t("Removing…")
                                    } else {
                                        i18n::t("Remove contact")
                                    })
                                    .icon(IconName::Trash)
                                    .danger()
                                    .rounded(px(10.))
                                    .disabled(detail.removing)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.remove_contact(cx)
                                    })),
                            ),
                    )
            } else {
                card.p(px(18.))
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(
                        h_flex()
                            .w_full()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap(px(12.))
                            .child(
                                h_flex()
                                    .flex_1()
                                    .min_w(px(200.))
                                    .items_center()
                                    .gap(px(11.))
                                    .child(
                                        div()
                                            .size(px(30.))
                                            .flex_shrink_0()
                                            .rounded(px(9.))
                                            .bg(theme::with_alpha(0xf87171, 0.12))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(
                                                Icon::new(IconName::Trash)
                                                    .size(px(15.))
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
                                                    .text_size(px(13.5))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(theme::text())
                                                    .child(i18n::t("Danger zone")),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(11.5))
                                                    .line_height(relative(1.4))
                                                    .text_color(theme::muted())
                                                    .child(i18n::t(
                                                        "Remove this contact. Chat history is kept.",
                                                    )),
                                            ),
                                    ),
                            )
                            .child(
                                Button::new("contact-remove")
                                    .label(if detail.removed {
                                        i18n::t("Contact removed")
                                    } else {
                                        i18n::t("Remove contact")
                                    })
                                    .icon(IconName::Trash)
                                    .outline()
                                    .rounded(px(10.))
                                    .when(!detail.removed, |this| {
                                        this.border_color(theme::with_alpha(0xf87171, 0.28))
                                            .bg(theme::with_alpha(0xf87171, 0.08))
                                            .text_color(theme::danger_text())
                                    })
                                    .when(detail.removed, |this| {
                                        this.text_color(theme::muted())
                                    })
                                    .disabled(detail.removed)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if !removed {
                                            this.confirm_remove_contact(cx);
                                        }
                                    })),
                            ),
                    )
            }
        });

        v_flex()
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .overflow_y_scrollbar()
            .bg(theme::background())
            .items_center()
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(760.))
                    .px(px(24.))
                    .pt(px(24.))
                    .pb(px(36.))
                    .gap(px(16.))
                    .child(hero)
                    .when_some(loading_card, |this, card| this.child(card))
                    .when_some(error_card, |this, card| this.child(card))
                    .when_some(self_notice, |this, notice| this.child(notice))
                    .when_some(status_banner, |this, banner| this.child(banner))
                    .when_some(profile_card, |this, card| this.child(card))
                    .when_some(remark_card, |this, card| this.child(card))
                    .when_some(privacy_card, |this, card| this.child(card))
                    .when_some(danger_card, |this, card| this.child(card)),
            )
    }

    fn render_contact_discovery(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = cx.theme().colors;
        let discovery = self.contacts.discovery.clone();
        let privacy = self.contacts.request_privacy.clone();
        let mut panel = div()
            .flex_1()
            .min_w(px(0.))
            .overflow_y_scrollbar()
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .child(div().text_xl().child(Label::new(i18n::t("WeChat search"))))
            .when(self.contacts.discovering, |this| {
                this.child(
                    div()
                        .text_sm()
                        .text_color(colors.muted_foreground)
                        .child(Label::new(i18n::t("Searching WeChat…"))),
                )
            })
            .when_some(self.contacts.discovery_error.clone(), |this, error| {
                this.child(
                    div()
                        .text_sm()
                        .text_color(theme::danger_text())
                        .child(Label::new(error)),
                )
            });
        if let Some(discovery) = &discovery {
            let name = if discovery.display_name.trim().is_empty() {
                self.contacts.discovery_query.clone()
            } else {
                discovery.display_name.clone()
            };
            panel = panel.child(
                div().text_lg().child(Label::new(name)).child(
                    div()
                        .text_xs()
                        .text_color(colors.muted_foreground)
                        .child(Label::new(trf!("Source: {}", discovery.source))),
                ),
            );
            if let Some(contact_id) = discovery.contact_id.clone() {
                panel = panel.child(
                    h_flex()
                        .gap_2()
                        .child(Label::new(i18n::t("Already in contacts")))
                        .child(
                            Button::new("discovery-chat")
                                .label(i18n::t("Chat"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.start_chat_by_id(&contact_id, cx)
                                })),
                        ),
                );
            } else if let Some(request) = &discovery.request {
                panel = panel
                    .child(div().text_sm().child(Label::new(trf!(
                        "Request: {} · {}",
                        request_status(request),
                        request_direction_label(request)
                    ))))
                    .when(
                        request.actionable && request.direction != "outgoing",
                        |this| {
                            this.child(
                                Button::new("discovery-open-requests")
                                    .label(i18n::t("Open friend requests"))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.set_active_view(RailView::Requests, cx)
                                    })),
                            )
                        },
                    );
            } else if let Some(_recipient_ref) = discovery
                .recipient_ref
                .clone()
                .filter(|value| !value.trim().is_empty())
            {
                panel = panel
                    .child(
                        div()
                            .text_xs()
                            .text_color(colors.muted_foreground)
                            .child(Label::new(i18n::t("Friend request message"))),
                    )
                    .child(Input::new(&self.contact_request_input))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new("request-privacy-all")
                                    .label(if !privacy.chats_only {
                                        i18n::t("• All visible")
                                    } else {
                                        i18n::t("All visible")
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.toggle_request_privacy("chats_only", cx)
                                    })),
                            )
                            .child(
                                Button::new("request-privacy-chats")
                                    .label(if privacy.chats_only {
                                        i18n::t("• Chats only")
                                    } else {
                                        i18n::t("Chats only")
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.toggle_request_privacy("chats_only", cx)
                                    })),
                            ),
                    )
                    .when(!privacy.chats_only, |this| {
                        let chats_only = privacy.chats_only;
                        this.child(
                            h_flex()
                                .gap_2()
                                .child(
                                    Button::new("request-privacy-hidden-my")
                                        .label(if privacy.hide_my_posts {
                                            i18n::t("• Hide my Moments")
                                        } else {
                                            i18n::t("Hide my Moments")
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if !chats_only {
                                                this.toggle_request_privacy("hide_my_posts", cx)
                                            }
                                        })),
                                )
                                .child(
                                    Button::new("request-privacy-hidden-theirs")
                                        .label(if privacy.hide_their_posts {
                                            i18n::t("• Hide their Moments")
                                        } else {
                                            i18n::t("Hide their Moments")
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if !chats_only {
                                                this.toggle_request_privacy("hide_their_posts", cx)
                                            }
                                        })),
                                ),
                        )
                    })
                    .child(
                        Button::new("contact-request-send")
                            .label(if self.contacts.request_sending {
                                i18n::t("Sending…")
                            } else if self.contacts.request_sent {
                                i18n::t("Request sent")
                            } else {
                                i18n::t("Send friend request")
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                if !this.contacts.request_sent && !this.contacts.request_uncertain {
                                    this.send_contact_request(cx)
                                }
                            })),
                    );
            }
            if self.contacts.request_sent {
                panel = panel.child(
                    div()
                        .text_sm()
                        .text_color(colors.muted_foreground)
                        .child(Label::new(i18n::t("Friend request sent."))),
                );
            }
            if let Some(error) = &self.contacts.request_error {
                panel = panel.child(
                    div()
                        .text_sm()
                        .text_color(theme::danger_text())
                        .child(Label::new(error.clone())),
                );
            }
            if !self.contacts.request_sent
                && !self.contacts.request_uncertain
                && discovery.recipient_ref.is_none()
                && discovery.contact_id.is_none()
                && discovery.request.is_none()
            {
                panel = panel.child(div().text_sm().text_color(colors.muted_foreground).child(
                    Label::new(i18n::t("This result cannot be added from here right now.")),
                ));
            }
        }
        panel
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) enum PrivacyPatch {
    ChatsOnly(bool),
    HideMyPosts(bool),
    HideTheirPosts(bool),
}

#[cfg(test)]
mod header_layout_tests {
    use super::contacts_find_shows_label;

    #[test]
    fn narrow_contact_lists_use_the_icon_only_find_button() {
        assert!(!contacts_find_shows_label(227.0));
        assert!(contacts_find_shows_label(260.0));
        assert!(contacts_find_shows_label(308.0));
    }
}
