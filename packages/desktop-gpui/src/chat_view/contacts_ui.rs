//! Contacts directory, contact detail editor, WeChat discovery and friend
//! request preflight, plus shared contact-request display helpers.

use super::*;
use gpui_kit::component::label::Label;
use std::collections::HashSet;
use wechat_hub_client::client::HubApiError;
use wechat_hub_client::models::{
    Contact, ContactDiscovery, ContactPrivacySettings, ContactRequest, GroupSummary,
};

const PRIVACY_VERSION_HINT: &str =
    "Refresh the contact profile before changing remarks or relationship privacy.";
const PRIVACY_UNAVAILABLE_HINT: &str =
    "This contact is not an ordinary friend, or its profile has not synced yet.";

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
        "WeCom customer service".to_owned()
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
        "WeCom customer service".to_owned()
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

pub(super) fn contact_can_edit(contact: &Contact, own_username: Option<&str>) -> bool {
    let peer = contact_peer(contact);
    !peer.is_empty()
        && own_username.is_none_or(|own| own != peer)
        && !peer.starts_with("gh_")
        && !peer.ends_with("@openim")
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

pub(super) fn request_status(item: &ContactRequest) -> &'static str {
    if item.actionable {
        "Ready to handle"
    } else if item.is_contact || item.state == "contact" {
        "Already friends"
    } else if item.state == "request_sent" {
        "Waiting for confirmation"
    } else {
        "Handled"
    }
}

pub(super) fn request_direction_label(item: &ContactRequest) -> &'static str {
    if item.direction == "outgoing" {
        "Sent request"
    } else {
        "Received request"
    }
}

pub(super) fn request_message_side(direction: &str) -> &'static str {
    if direction == "outgoing" {
        "Sent by me"
    } else {
        "Sent by them"
    }
}

/// Formats Unix seconds as a compact UTC timestamp without pulling in a date
/// library. The value is informational only.
pub(super) fn format_request_time(seconds: i64) -> String {
    if seconds <= 0 {
        return "Unknown".into();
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

fn privacy_hint(code: &str) -> &'static str {
    match code {
        "contact_privacy_unresolved" => "Refresh the contact profile before setting privacy.",
        "ordinary_contact_required" => "This contact does not support relationship privacy.",
        "profile_identity_unavailable" => "Local profile unavailable; sign in again and retry.",
        _ => "The contact's relationship settings cannot be read right now.",
    }
}

fn operation_failure_message(state: &str) -> &'static str {
    if state == "needs_review" {
        "Outcome unknown. Refresh before trying again."
    } else {
        "The operation did not complete. Try again later."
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
                        this.contacts.error = Some(format!("Could not read contacts: {error:#}"));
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
            self.contacts.sync_status = Some("No account to sync".into());
            cx.notify();
            return;
        };
        if !self.state.is_signed_in() {
            self.contacts.sync_failed = true;
            self.contacts.sync_status = Some("Sign in before syncing contacts".into());
            cx.notify();
            return;
        }
        self.contacts.syncing = true;
        self.contacts.sync_failed = false;
        self.contacts.sync_status = Some("Syncing contacts…".into());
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
                        this.contacts.sync_status = Some("Contacts synced".into());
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
                            format!(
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
                        this.contacts.sync_status = Some(format!("Contact sync failed: {error:#}"));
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
            self.contacts.group_sync_status = Some("Sign in before syncing groups".into());
            cx.notify();
            return;
        }
        self.contacts.syncing_groups = true;
        self.contacts.group_sync_failed = false;
        self.contacts.group_sync_status = Some("Syncing groups…".into());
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
                        this.contacts.group_sync_status = Some("Groups synced".into());
                        this.refresh(cx);
                    }
                    Ok(wait) => {
                        this.contacts.group_sync_failed = true;
                        this.contacts.group_sync_status = Some(if wait.terminal {
                            operation_failure_message(&wait.operation.state).to_owned()
                        } else {
                            "Group sync did not finish".into()
                        });
                    }
                    Err(error) => {
                        this.contacts.group_sync_failed = true;
                        this.contacts.group_sync_status =
                            Some(format!("Group sync failed: {error:#}"));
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
                    this.groups.group_list_error = Some(format!("Group list failed: {error:#}"));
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
            self.status("Sign in before starting a chat", cx);
            return;
        }
        self.active_view = RailView::Chats;
        self.contacts.detail = None;
        if let Some(index) = self.state.threads.iter().position(|thread| thread.id == id) {
            let thread = self.state.threads[index].clone();
            if self.state.select_thread(thread.id.clone()) {
                self.reset_media_view();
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
            self.contacts.discovery_error = Some("Enter a WeChat ID or phone number first".into());
            cx.notify();
            return;
        }
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            return;
        };
        if !self.state.is_signed_in() {
            self.contacts.discovery_error = Some("Sign in before searching WeChat".into());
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
                                "No WeChat account found for that ID".to_owned()
                            }
                            Some(api) if matches!(api.status, 401 | 403 | 409) => {
                                "Sign in and finish syncing before searching WeChat".to_owned()
                            }
                            _ => format!("WeChat search failed: {error:#}"),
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
                Some("This account cannot receive a request right now".into());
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
                        this.contacts.request_error = Some(
                            "Outcome unknown. Refresh the friend request inbox before retrying."
                                .into(),
                        );
                        this.trace(serde_json::json!({
                            "event": "contact.request.needs_review",
                            "operation": wait.operation.id,
                        }));
                    }
                    Ok(wait) => {
                        let message = if wait.terminal {
                            operation_failure_message(&wait.operation.state).to_owned()
                        } else {
                            format!(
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
                                "Sign in and finish syncing before sending requests".to_owned()
                            }
                            _ => format!("Friend request failed: {error:#}"),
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
        self.contacts.detail = Some(ContactDetailState::new(contact_id));
        self.trace(serde_json::json!({
            "event": "contact.detail.open",
            "id": self.contacts.detail.as_ref().map(|detail| detail.contact_id.clone()),
        }));
        self.load_contact_profile(cx);
        cx.notify();
    }

    pub(super) fn close_contact_detail(&mut self, cx: &mut Context<Self>) {
        if let Some(detail) = &mut self.contacts.detail {
            detail.remark_edit_seq = detail.remark_edit_seq.wrapping_add(1);
        }
        self.contacts.detail = None;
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
                        detail.remark = profile.remark.clone().unwrap_or_default();
                        detail.saved_remark = detail.remark.clone();
                        detail.remark_sync_pending = true;
                        detail.profile = Some(profile);
                        detail.error = None;
                    }
                    Err(error) => {
                        detail.error = Some(format!("Could not read contact: {error:#}"));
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
            detail.status = Some("Remark must be at most 256 bytes".into());
            cx.notify();
            return;
        }
        let Some(profile) = detail.profile.as_ref() else {
            return;
        };
        if !matches!(profile.privacy_version.as_deref(), Some(version) if !version.is_empty()) {
            detail.status_failed = true;
            detail.status = Some(PRIVACY_VERSION_HINT.into());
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
        detail.status = Some("Saving remark…".into());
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
                            detail.status = Some("Remark saved".into());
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
                                "Remark save did not finish".into()
                            });
                        }
                        Err(error) => {
                            detail.status_failed = true;
                            detail.status = Some(format!("Could not save remark: {error:#}"));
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
            detail.status = Some(PRIVACY_VERSION_HINT.into());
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
        detail.status = Some("Saving relationship privacy…".into());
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
                let (ok, message) = match result {
                    Ok(_) => (true, String::new()),
                    Err(error) => (false, format!("{error:#}")),
                };
                if let Some(detail) = &mut this.contacts.detail
                    && detail.contact_id == contact_id
                {
                    detail.saving_privacy = false;
                    if ok {
                        detail.status_failed = false;
                        detail.status =
                            Some("Relationship privacy saved; waiting for sync…".into());
                    } else {
                        detail.status_failed = true;
                        detail.status = Some(if message.contains("needs_review") {
                            "Outcome unknown. Refresh before retrying.".into()
                        } else if message.contains("contact_privacy_unresolved") {
                            privacy_hint("contact_privacy_unresolved").into()
                        } else {
                            format!("Could not save privacy: {message}")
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
                        "error": message,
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
                        && detail.remark_edit_seq == 0
                    {
                        // Keep the card fresh while the privacy sync settles.
                        detail.profile = Some(profile.clone());
                        if detail.remark == detail.saved_remark {
                            detail.remark = profile.remark.clone().unwrap_or_default();
                            detail.saved_remark = detail.remark.clone();
                            detail.remark_sync_pending = true;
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
        detail.status = Some("Removing contact…".into());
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
                            detail.status = Some("Contact removed. Chat history is kept.".into());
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
                                "Contact removal did not finish".into()
                            });
                        }
                        Err(error) => {
                            detail.status_failed = true;
                            detail.status = Some(format!("Could not remove contact: {error:#}"));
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

    pub(super) fn render_contacts(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = cx.theme().colors;
        let query = self
            .contacts_search_input
            .read(cx)
            .value()
            .trim()
            .to_lowercase();
        let counts = openim_counts(&self.contacts.contacts);
        let known_names: HashMap<String, String> = self.contact_names_cache();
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

        let list_column = div()
            .w(px(340.))
            .flex()
            .flex_col()
            .border_r_1()
            .border_color(colors.border)
            .min_h(px(0.))
            .child(
                div().p_3().flex().flex_col().gap_2().child(
                    h_flex()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .text_lg()
                                .child(Label::new(format!("Contacts · {personal_count}"))),
                        )
                        .child(
                            h_flex()
                                .gap_1()
                                .child(
                                    Button::new("contacts-sync")
                                        .label(if self.contacts.syncing {
                                            "Syncing…"
                                        } else {
                                            "Sync contacts"
                                        })
                                        .on_click(cx.listener(|this, _, _, cx| this.sync_contacts(cx))),
                                )
                                .child(
                                    Button::new("groups-sync")
                                        .label(if self.contacts.syncing_groups {
                                            "Syncing groups…"
                                        } else {
                                            "Sync groups"
                                        })
                                        .on_click(cx.listener(|this, _, _, cx| this.sync_groups(cx))),
                                ),
                        ),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .child(Input::new(&self.contacts_search_input).flex_1())
                        .child(
                            Button::new("contacts-discover")
                                .label(if self.contacts.discovering {
                                    "Searching…"
                                } else {
                                    "Find on WeChat"
                                })
                                .on_click(cx.listener(|this, _, _, cx| this.discover_contact(cx))),
                        ),
                )
                .when_some(sync_status, |this, status| {
                    this.child(
                        div()
                            .text_xs()
                            .text_color(if sync_failed {
                                Hsla::from(rgb(0xdc2626))
                            } else {
                                colors.muted_foreground
                            })
                            .child(Label::new(status)),
                    )
                })
                .when_some(group_sync_status, |this, status| {
                    this.child(
                        div()
                            .text_xs()
                            .text_color(if group_sync_failed {
                                Hsla::from(rgb(0xdc2626))
                            } else {
                                colors.muted_foreground
                            })
                            .child(Label::new(status)),
                    )
                })
                .when_some(error, |this, error| {
                    this.child(
                        h_flex()
                            .gap_2()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(0xdc2626))
                                    .child(Label::new(error)),
                            )
                            .child(
                                Button::new("contacts-retry")
                                    .label("Retry")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.load_contacts_directory(true, cx)
                                    })),
                            ),
                    )
                }),
            )
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scrollbar()
                    .p_2()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .when(loading && self.contacts.contacts.is_empty(), |this| {
                        this.child(
                            div()
                                .text_sm()
                                .text_color(colors.muted_foreground)
                                .child(Label::new("Loading contacts…")),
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
                                .p_2()
                                .text_sm()
                                .text_color(colors.muted_foreground)
                                .child(Label::new(
                                    "No contacts yet. Sync contacts, or type a WeChat ID and press Enter to chat.",
                                )),
                        )
                    })
                    .when(!query.is_empty() && search_results.is_empty(), |this| {
                        this.child(
                            div()
                                .p_2()
                                .text_sm()
                                .text_color(colors.muted_foreground)
                                .child(Label::new(
                                    "No matching contacts. Press Enter to chat with this ID, or use Find on WeChat.",
                                )),
                        )
                    })
                    .when_some(
                        (!self.groups.group_list.is_empty()).then(|| self.groups.group_list.clone()),
                        |this, groups| {
                            this.child(
                                div().pt_2().flex().flex_col().gap_1().child(
                                    div()
                                        .text_xs()
                                        .text_color(colors.muted_foreground)
                                        .child(Label::new(format!("Groups · {}", groups.len()))),
                                ).children(groups.into_iter().map(|group| {
                                    let id = group.room_id.clone();
                                    let label = group
                                        .display_name
                                        .clone()
                                        .filter(|name| !name.trim().is_empty())
                                        .unwrap_or_else(|| group.id.clone());
                                    div().px_2().py_1().child(
                                        Button::new(SharedString::from(format!("group-{id}")))
                                            .label(label)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.start_chat_by_id(&id, cx)
                                            })),
                                    )
                                })),
                            )
                        },
                    )
                    .when_some(self.groups.group_list_error.clone(), |this, error| {
                        this.child(
                            div()
                                .text_xs()
                                .text_color(rgb(0xdc2626))
                                .child(Label::new(error)),
                        )
                    }),
            )
            .when(!query.is_empty(), |this| {
                this.child(
                    div()
                        .p_2()
                        .border_t_1()
                        .border_color(colors.border)
                        .child(
                            Button::new("contacts-start-query")
                                .label(format!("Chat with \"{query}\" by ID"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.start_chat_with_query(cx)
                                })),
                        ),
                )
            });

        let right_panel: AnyElement = if let Some(detail) = self.contacts.detail.clone() {
            self.render_contact_detail(&detail, cx).into_any_element()
        } else if self.contacts.discovery.is_some()
            || self.contacts.discovering
            || self.contacts.discovery_error.is_some()
        {
            self.render_contact_discovery(cx).into_any_element()
        } else {
            div()
                .flex_1()
                .p_4()
                .flex()
                .flex_col()
                .gap_2()
                .child(div().text_lg().child(Label::new("Contacts")))
                .child(
                    div()
                        .text_sm()
                        .text_color(colors.muted_foreground)
                        .child(Label::new(
                            "Search the loaded directory, open a contact's profile, or look up a WeChat ID to send a friend request.",
                        )),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new("contacts-list-groups")
                                .label("List groups")
                                .on_click(cx.listener(|this, _, _, cx| this.list_groups(cx))),
                        ),
                )
                .into_any_element()
        };

        div()
            .flex_1()
            .min_h(px(0.))
            .flex()
            .flex_row()
            .child(list_column)
            .child(right_panel)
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
        let colors = cx.theme().colors;
        let own_username = self
            .state
            .account_summary
            .as_ref()
            .and_then(|summary| summary.own_username.clone());
        if !query.is_empty() {
            return search_results
                .iter()
                .map(|contact| {
                    self.render_contact_row(contact, counts, own_username.as_deref(), false, cx)
                })
                .collect();
        }
        let groups = [
            (
                "personal",
                "Personal",
                personal_contacts(&self.contacts.contacts),
            ),
            (
                "official",
                "Official accounts",
                official_contacts(&self.contacts.contacts),
            ),
            (
                "service",
                "Service accounts",
                service_contacts(&self.contacts.contacts),
            ),
            (
                "wecom",
                "WeCom contacts",
                wecom_contacts(&self.contacts.contacts),
            ),
            (
                "system",
                "System accounts",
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
                div()
                    .id(SharedString::from(format!("contact-group-{key}")))
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(|style| style.bg(colors.muted))
                    .on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.toggle_contact_group(&key_owned, cx)
                        }),
                    )
                    .child(Label::new(format!(
                        "{} {} · {}",
                        if expanded { "▾" } else { "▸" },
                        label,
                        items.len()
                    )))
                    .into_any_element(),
            );
            if expanded {
                for contact in items {
                    rows.push(self.render_contact_row(
                        contact,
                        counts,
                        own_username.as_deref(),
                        true,
                        cx,
                    ));
                }
            }
        }
        rows
    }

    fn render_contact_row(
        &self,
        contact: &Contact,
        counts: &HashMap<String, usize>,
        own_username: Option<&str>,
        _nested: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = cx.theme().colors;
        let contact = contact.clone();
        let name = contact_display_name(&contact, counts);
        let peer = contact_peer(&contact);
        let alias = contact
            .alias
            .clone()
            .filter(|alias| !alias.trim().is_empty());
        let can_edit = contact_can_edit(&contact, own_username);
        let contact_for_chat = contact.clone();
        let detail_id = peer.clone();
        div()
            .id(SharedString::from(format!("contact-{peer}")))
            .px_2()
            .py_1()
            .rounded_md()
            .border_1()
            .border_color(colors.border)
            .flex()
            .flex_col()
            .gap_1()
            .child(
                h_flex()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w(px(0.))
                            .child(Label::new(name))
                            .when_some(alias, |this, alias| {
                                this.child(
                                    div()
                                        .text_xs()
                                        .text_color(colors.muted_foreground)
                                        .child(Label::new(alias)),
                                )
                            })
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(colors.muted_foreground)
                                    .child(Label::new(peer.clone())),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .child(
                                Button::new(SharedString::from(format!("contact-chat-{peer}")))
                                    .label("Chat")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.start_chat_with_contact(&contact_for_chat, cx)
                                    })),
                            )
                            .when(can_edit, |this| {
                                this.child(
                                    Button::new(SharedString::from(format!(
                                        "contact-detail-{detail_id}"
                                    )))
                                    .label("Profile")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.open_contact_detail(&detail_id, cx)
                                    })),
                                )
                            }),
                    ),
            )
            .into_any_element()
    }

    fn render_contact_detail(
        &self,
        detail: &ContactDetailState,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let colors = cx.theme().colors;
        let profile = detail.profile.clone();
        let name = profile
            .as_ref()
            .map(contact_name)
            .unwrap_or_else(|| detail.contact_id.clone());
        let privacy = profile
            .as_ref()
            .and_then(|profile| profile.privacy.clone())
            .unwrap_or_default();
        let privacy_editable = profile.as_ref().is_some_and(|profile| {
            matches!(profile.privacy_version.as_deref(), Some(version) if !version.is_empty())
                && profile.privacy_unavailable.is_none()
        }) && !detail.removed;
        let chats_only_privacy = privacy.chats_only;
        let hide_my_posts_privacy = privacy.hide_my_posts;
        let hide_their_posts_privacy = privacy.hide_their_posts;
        let removed = detail.removed;
        let busy =
            detail.saving_remark || detail.saving_privacy || detail.removing || detail.removed;
        let remark_disabled = busy
            || !profile.as_ref().is_some_and(|profile| {
                matches!(profile.privacy_version.as_deref(), Some(version) if !version.is_empty())
            });
        let remark_changed = detail.remark.trim() != detail.saved_remark.trim();
        let is_self = self
            .state
            .account_summary
            .as_ref()
            .and_then(|summary| summary.own_username.as_deref())
            .is_some_and(|own| !own.trim().is_empty() && own.trim() == detail.contact_id);
        let hint = if profile.as_ref().and_then(|profile| profile.remark_pending) == Some(true) {
            "Waiting for WeChat to save the remark…"
        } else if remark_changed {
            "Saves automatically after you stop typing"
        } else {
            "Only you can see the remark"
        };
        let display_lines = profile.as_ref().map(|profile| {
            [
                (
                    "Nickname",
                    profile.nickname.clone().unwrap_or_else(|| "—".into()),
                ),
                ("Alias", profile.alias.clone().unwrap_or_default()),
                (
                    "Username",
                    if profile.username.trim().is_empty() {
                        profile.id.clone()
                    } else {
                        profile.username.clone()
                    },
                ),
            ]
        });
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
                            .child(div().text_xl().child(Label::new(name)))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(colors.muted_foreground)
                                    .child(Label::new(format!("Contact · {}", detail.contact_id))),
                            ),
                    )
                    .child(
                        Button::new("contact-detail-close")
                            .label("Close")
                            .on_click(cx.listener(|this, _, _, cx| this.close_contact_detail(cx))),
                    ),
            )
            .when_some(detail.error.clone(), |this, error| {
                this.child(
                    h_flex()
                        .gap_2()
                        .child(
                            div()
                                .text_sm()
                                .text_color(rgb(0xdc2626))
                                .child(Label::new(error)),
                        )
                        .child(
                            Button::new("contact-detail-retry").label("Retry").on_click(
                                cx.listener(|this, _, _, cx| this.load_contact_profile(cx)),
                            ),
                        ),
                )
            })
            .when(detail.loading && profile.is_none(), |this| {
                this.child(
                    div()
                        .text_sm()
                        .text_color(colors.muted_foreground)
                        .child(Label::new("Loading contact profile…")),
                )
            })
            .when(is_self, |this| {
                this.child(
                    div()
                        .text_sm()
                        .text_color(colors.muted_foreground)
                        .child(Label::new(
                            "This is your own account; its profile cannot be edited here.",
                        )),
                )
            })
            .when_some(
                profile.as_ref().map(|profile| {
                    !profile
                        .privacy_version
                        .as_deref()
                        .is_some_and(|version| !version.is_empty())
                        && profile.privacy_unavailable.is_none()
                        && profile.local_type.is_none()
                }),
                |this, show| {
                    if show {
                        this.child(
                            div()
                                .text_sm()
                                .text_color(colors.muted_foreground)
                                .child(Label::new(PRIVACY_UNAVAILABLE_HINT)),
                        )
                    } else {
                        this
                    }
                },
            )
            .when_some(display_lines, |this, lines| {
                this.child(
                    div()
                        .p_3()
                        .rounded_md()
                        .border_1()
                        .border_color(colors.border)
                        .flex()
                        .flex_col()
                        .gap_1()
                        .children(
                            lines
                                .into_iter()
                                .filter(|(_, value)| !value.is_empty())
                                .enumerate()
                                .map(|(index, (label, value))| {
                                    h_flex()
                                        .id(SharedString::from(format!("contact-line-{index}")))
                                        .gap_2()
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(colors.muted_foreground)
                                                .child(Label::new(label)),
                                        )
                                        .child(div().text_sm().child(Label::new(value)))
                                }),
                        ),
                )
            })
            .when(profile.is_some(), |this| {
                this.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_xs()
                                .text_color(colors.muted_foreground)
                                .child(Label::new("Remark")),
                        )
                        .child(
                            h_flex()
                                .gap_2()
                                .child(Input::new(&self.contact_remark_input).flex_1())
                                .child(
                                    Button::new("contact-remark-save")
                                        .label(if detail.saving_remark {
                                            "Saving…"
                                        } else {
                                            "Save remark"
                                        })
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.save_contact_remark_now(cx)
                                        })),
                                ),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(colors.muted_foreground)
                                .child(Label::new(hint)),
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
                                .child(Label::new("Relationship privacy")),
                        )
                        .when_some(
                            profile.as_ref().and_then(|profile| {
                                profile
                                    .privacy_unavailable
                                    .as_deref()
                                    .filter(|code| !code.is_empty())
                                    .map(|code| privacy_hint(code).to_owned())
                            }),
                            |this, hint| {
                                this.child(
                                    div()
                                        .text_xs()
                                        .text_color(colors.muted_foreground)
                                        .child(Label::new(hint)),
                                )
                            },
                        )
                        .child(
                            h_flex()
                                .gap_2()
                                .child(
                                    Button::new("contact-privacy-all")
                                        .label(if !privacy.chats_only {
                                            "• All visible"
                                        } else {
                                            "All visible"
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if privacy_editable {
                                                this.change_contact_privacy(
                                                    PrivacyPatch::ChatsOnly(false),
                                                    cx,
                                                )
                                            }
                                        })),
                                )
                                .child(
                                    Button::new("contact-privacy-chats")
                                        .label(if privacy.chats_only {
                                            "• Chats only"
                                        } else {
                                            "Chats only"
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if privacy_editable {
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
                                h_flex()
                                    .gap_2()
                                    .child(
                                        Button::new("contact-privacy-hide-my")
                                            .label(if hide_my_posts_privacy {
                                                "• Hide my Moments"
                                            } else {
                                                "Hide my Moments"
                                            })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if privacy_editable {
                                                    this.change_contact_privacy(
                                                        PrivacyPatch::HideMyPosts(
                                                            !hide_my_posts_privacy,
                                                        ),
                                                        cx,
                                                    )
                                                }
                                            })),
                                    )
                                    .child(
                                        Button::new("contact-privacy-hide-theirs")
                                            .label(if hide_their_posts_privacy {
                                                "• Hide their Moments"
                                            } else {
                                                "Hide their Moments"
                                            })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if privacy_editable {
                                                    this.change_contact_privacy(
                                                        PrivacyPatch::HideTheirPosts(
                                                            !hide_their_posts_privacy,
                                                        ),
                                                        cx,
                                                    )
                                                }
                                            })),
                                    ),
                            )
                        })
                        .when(detail.saving_privacy || !privacy_editable, |this| {
                            this.child(div().text_xs().text_color(colors.muted_foreground).child(
                                Label::new(if detail.saving_privacy {
                                    "Saving relationship privacy…"
                                } else {
                                    PRIVACY_VERSION_HINT
                                }),
                            ))
                        })
                        .when(
                            profile.as_ref().and_then(|profile| profile.privacy_pending)
                                == Some(true),
                            |this| {
                                this.child(
                                    div().text_xs().text_color(colors.muted_foreground).child(
                                        Label::new(
                                            "Waiting for the saved privacy setting to sync…",
                                        ),
                                    ),
                                )
                            },
                        ),
                )
                .when_some(detail.status.clone(), |this, status| {
                    this.child(
                        div()
                            .text_sm()
                            .text_color(if detail.status_failed {
                                Hsla::from(rgb(0xdc2626))
                            } else {
                                colors.muted_foreground
                            })
                            .child(Label::new(status)),
                    )
                })
                .when(!is_self, |this| {
                    this.child(
                        div()
                            .p_3()
                            .rounded_md()
                            .border_1()
                            .border_color(colors.border)
                            .flex()
                            .flex_col()
                            .gap_2()
                            .when(detail.confirm_remove, |this| {
                                this.child(Label::new(
                                    "Remove this person from your contacts? Chat history is kept.",
                                ))
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .child(
                                            Button::new("contact-remove-cancel")
                                                .label("Cancel")
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.cancel_remove_contact(cx)
                                                })),
                                        )
                                        .child(
                                            Button::new("contact-remove-confirm")
                                                .label(if detail.removing {
                                                    "Removing…"
                                                } else {
                                                    "Remove contact"
                                                })
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.remove_contact(cx)
                                                })),
                                        ),
                                )
                            })
                            .when(!detail.confirm_remove, |this| {
                                this.child(
                                    Button::new("contact-remove")
                                        .label(if detail.removed {
                                            "Contact removed"
                                        } else {
                                            "Remove contact"
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if !removed {
                                                this.confirm_remove_contact(cx)
                                            }
                                        })),
                                )
                            }),
                    )
                })
                .when(remark_disabled && !busy, |this| {
                    this.child(
                        div()
                            .text_xs()
                            .text_color(colors.muted_foreground)
                            .child(Label::new(PRIVACY_VERSION_HINT)),
                    )
                })
            })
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
            .child(div().text_xl().child(Label::new("WeChat search")))
            .when(self.contacts.discovering, |this| {
                this.child(
                    div()
                        .text_sm()
                        .text_color(colors.muted_foreground)
                        .child(Label::new("Searching WeChat…")),
                )
            })
            .when_some(self.contacts.discovery_error.clone(), |this, error| {
                this.child(
                    div()
                        .text_sm()
                        .text_color(rgb(0xdc2626))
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
                        .child(Label::new(format!("Source: {}", discovery.source))),
                ),
            );
            if let Some(contact_id) = discovery.contact_id.clone() {
                panel =
                    panel.child(
                        h_flex()
                            .gap_2()
                            .child(Label::new("Already in contacts"))
                            .child(Button::new("discovery-chat").label("Chat").on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.start_chat_by_id(&contact_id, cx)
                                }),
                            )),
                    );
            } else if let Some(request) = &discovery.request {
                panel = panel
                    .child(div().text_sm().child(Label::new(format!(
                        "Request: {} · {}",
                        request_status(request),
                        request_direction_label(request)
                    ))))
                    .when(
                        request.actionable && request.direction != "outgoing",
                        |this| {
                            this.child(
                                Button::new("discovery-open-requests")
                                    .label("Open friend requests")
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
                            .child(Label::new("Friend request message")),
                    )
                    .child(Input::new(&self.contact_request_input))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new("request-privacy-all")
                                    .label(if !privacy.chats_only {
                                        "• All visible"
                                    } else {
                                        "All visible"
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.toggle_request_privacy("chats_only", cx)
                                    })),
                            )
                            .child(
                                Button::new("request-privacy-chats")
                                    .label(if privacy.chats_only {
                                        "• Chats only"
                                    } else {
                                        "Chats only"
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
                                            "• Hide my Moments"
                                        } else {
                                            "Hide my Moments"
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
                                            "• Hide their Moments"
                                        } else {
                                            "Hide their Moments"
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
                                "Sending…"
                            } else if self.contacts.request_sent {
                                "Request sent"
                            } else {
                                "Send friend request"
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
                        .child(Label::new("Friend request sent.")),
                );
            }
            if let Some(error) = &self.contacts.request_error {
                panel = panel.child(
                    div()
                        .text_sm()
                        .text_color(rgb(0xdc2626))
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
                    Label::new("This result cannot be added from here right now."),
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
