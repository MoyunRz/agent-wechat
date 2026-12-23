//! Account, cache and AI settings panels plus account-level actions.

use super::*;
use gpui_kit::component::label::Label;

const CACHE_KINDS: [(&str, &str, &str); 5] = [
    ("image", "Images", "Received images"),
    ("sticker", "Stickers", "Stickers and emoji"),
    ("file", "Files", "Received files"),
    ("video", "Video", "Received videos"),
    ("voice", "Voice", "Voice messages"),
];

const CACHE_AGES: [(&str, Option<u64>); 6] = [
    ("24 hours", Some(24 * 3600)),
    ("3 days", Some(3 * 24 * 3600)),
    ("7 days", Some(7 * 24 * 3600)),
    ("14 days", Some(14 * 24 * 3600)),
    ("30 days", Some(30 * 24 * 3600)),
    ("All", None),
];

impl ChatView {
    pub(super) fn reset_account_panels(&mut self, account: Option<&str>, _cx: &mut Context<Self>) {
        self.ai_stream_stop.store(true, Ordering::Relaxed);
        self.ai_seq = self.ai_seq.wrapping_add(1);
        self.ai_streaming = false;
        self.ai_config = None;
        self.ai_config_loading = false;
        self.ai_config_error = None;
        self.ai_form_models.clear();
        self.ai_form_reasoning.clear();
        self.ai_saving = false;
        self.ai_pulling = false;
        self.ai_notice = None;
        self.ai_pull_note = None;
        self.ai_form_error = None;
        self.ai_error = None;
        self.ai_config_seq = self.ai_config_seq.wrapping_add(1);
        self.ai_inputs_sync_pending = true;

        self.settings_account = None;
        self.account_settings = None;
        self.settings_loading = false;
        self.settings_error = None;
        self.settings_saving_kind = None;
        self.settings_seq = self.settings_seq.wrapping_add(1);
        self.cache_purging = false;
        self.cache_purge_result = None;
        self.purge_confirm = None;
        self.account_refreshing = false;
        self.logging_out = false;
        self.offline_toggling = false;

        self.draft_threads.clear();
        self.contacts = contacts_ui::ContactsState::default();
        self.requests = requests_ui::RequestsState::default();
        self.groups = groups_ui::GroupsState::default();
        self.search = search_ui::GlobalSearchState::default();
        self.ai_loaded_account = account.map(str::to_owned);
        let store = account.map(ai_ui::read_ai_store).unwrap_or_default();
        let mut sessions = store.sessions;
        for session in &mut sessions {
            for message in &mut session.messages {
                message.pending = false;
            }
        }
        if sessions.is_empty() {
            sessions.push(ai_ui::new_session());
        }
        self.ai_sessions = sessions;
        self.ai_archived = store.archived;
        self.ai_active_id = self.ai_sessions.first().map(|session| session.id.clone());
        self.support.reset_for_account(account);
    }

    pub(super) fn select_settings_category(
        &mut self,
        category: SettingsCategory,
        cx: &mut Context<Self>,
    ) {
        self.settings_category = category;
        match category {
            SettingsCategory::Account => self.load_settings_account(cx),
            SettingsCategory::Cache => {
                self.load_settings_account(cx);
                self.load_account_settings(false, cx);
            }
            SettingsCategory::Ai => self.ensure_ai_config(false, cx),
        }
        cx.notify();
    }

    pub(super) fn load_settings_account(&mut self, cx: &mut Context<Self>) {
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            return;
        };
        if !self.state.is_signed_in() {
            return;
        }
        let seq = self.settings_seq;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { hub.get_account(&account) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if seq != this.settings_seq {
                    return;
                }
                match result {
                    Ok(summary) => {
                        this.trace(serde_json::json!({
                            "event": "account.detail",
                            "id": summary.id,
                            "authenticated": summary.authenticated,
                            "connection": summary.connection,
                            "offlineMode": summary.offline_mode,
                            "ownUsername": summary.own_username,
                        }));
                        this.state.account_authenticated = summary.authenticated;
                        this.state.account_summary = Some(summary.clone());
                        this.settings_account = Some(summary);
                        cx.notify();
                    }
                    Err(error) => {
                        this.trace(serde_json::json!({
                            "event": "account.detail.error",
                            "error": format!("{error:#}"),
                        }));
                        this.status(format!("Account refresh failed: {error:#}"), cx);
                    }
                }
            });
        })
        .detach();
    }

    pub(super) fn refresh_account_status(&mut self, cx: &mut Context<Self>) {
        if self.account_refreshing {
            return;
        }
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            self.status("No account to refresh", cx);
            return;
        };
        if !self.state.is_signed_in() {
            self.load_accounts(cx);
            return;
        }
        self.account_refreshing = true;
        self.status("Refreshing account status…", cx);
        self.trace(serde_json::json!({
            "event": "account.refresh",
            "account": account,
        }));
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { hub.get_account(&account) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.account_refreshing = false;
                match result {
                    Ok(summary) => {
                        let authenticated = summary.authenticated;
                        this.trace(serde_json::json!({
                            "event": "account.refreshed",
                            "id": summary.id,
                            "authenticated": authenticated,
                            "connection": summary.connection,
                            "offlineMode": summary.offline_mode,
                            "ownUsername": summary.own_username,
                            "contactSyncReady": summary.contact_sync_ready,
                        }));
                        this.status(
                            format!(
                                "Account {} refreshed ({})",
                                summary.id,
                                summary
                                    .connection
                                    .clone()
                                    .unwrap_or_else(|| if authenticated {
                                        "online"
                                    } else {
                                        "signed out"
                                    }
                                    .into())
                            ),
                            cx,
                        );
                        if this.state.account.as_deref() == Some(summary.id.as_str()) {
                            this.state.account_authenticated = authenticated;
                            this.state.account_summary = Some(summary.clone());
                            this.settings_account = Some(summary);
                            if authenticated {
                                this.refresh(cx);
                            } else {
                                this.load_accounts(cx);
                            }
                        } else {
                            this.load_accounts(cx);
                        }
                    }
                    Err(error) => {
                        this.trace(serde_json::json!({
                            "event": "account.refresh.error",
                            "error": format!("{error:#}"),
                        }));
                        this.status(format!("Refresh account failed: {error:#}"), cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn toggle_offline_mode(&mut self, cx: &mut Context<Self>) {
        if self.offline_toggling {
            return;
        }
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            self.status("No account to update", cx);
            return;
        };
        if !self.state.is_signed_in() {
            self.status("Sign in before changing offline mode", cx);
            return;
        }
        let currently_offline = self
            .state
            .account_summary
            .as_ref()
            .is_some_and(|summary| summary.offline_mode);
        let enabled = !currently_offline;
        self.offline_toggling = true;
        self.status(
            format!(
                "{} offline mode…",
                if enabled { "Enabling" } else { "Disabling" }
            ),
            cx,
        );
        self.trace(serde_json::json!({
            "event": "account.offline.request",
            "account": account,
            "enabled": enabled,
        }));
        cx.spawn(async move |this, cx| {
            let account_for_bg = account.clone();
            let result = cx
                .background_spawn(async move {
                    hub.set_offline_mode(&account_for_bg, enabled)?;
                    hub.get_account(&account_for_bg)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.offline_toggling = false;
                match result {
                    Ok(summary) => {
                        this.trace(serde_json::json!({
                            "event": "account.offline",
                            "account": account,
                            "enabled": enabled,
                            "offlineMode": summary.offline_mode,
                            "authenticated": summary.authenticated,
                        }));
                        this.status(
                            format!(
                                "Offline mode {}",
                                if summary.offline_mode {
                                    "enabled"
                                } else {
                                    "disabled"
                                }
                            ),
                            cx,
                        );
                        this.state.account_authenticated = summary.authenticated;
                        this.state.account_summary = Some(summary.clone());
                        this.settings_account = Some(summary);
                        this.refresh(cx);
                    }
                    Err(error) => {
                        this.trace(serde_json::json!({
                            "event": "account.offline.error",
                            "account": account,
                            "enabled": enabled,
                            "error": format!("{error:#}"),
                        }));
                        this.status(format!("Offline mode failed: {error:#}"), cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn logout_account(&mut self, cx: &mut Context<Self>) {
        if self.logging_out {
            return;
        }
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            self.status("No account to log out", cx);
            return;
        };
        if !self.state.is_signed_in() {
            self.status("Account is not signed in", cx);
            return;
        }
        self.logging_out = true;
        self.status("Logging out…", cx);
        self.trace(serde_json::json!({
            "event": "account.logout.request",
            "account": account,
        }));
        cx.spawn(async move |this, cx| {
            let account_for_bg = account.clone();
            let result = cx
                .background_spawn(async move { hub.logout(&account_for_bg) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.logging_out = false;
                match result {
                    Ok(_) => {
                        this.trace(serde_json::json!({
                            "event": "account.logout",
                            "account": account,
                        }));
                        this.state.clear_chat();
                        this.reset_media_view();
                        this.stop_events();
                        this.stop_login();
                        this.active_view = RailView::Chats;
                        this.state.account_authenticated = false;
                        if let Some(summary) = this.state.account_summary.as_mut() {
                            summary.authenticated = false;
                        }
                        this.settings_account = None;
                        this.status(format!("Logged out {account}"), cx);
                        this.load_accounts(cx);
                    }
                    Err(error) => {
                        this.trace(serde_json::json!({
                            "event": "account.logout.error",
                            "account": account,
                            "error": format!("{error:#}"),
                        }));
                        this.status(format!("Logout failed: {error:#}"), cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn load_account_settings(&mut self, force: bool, cx: &mut Context<Self>) {
        if !force && (self.account_settings.is_some() || self.settings_loading) {
            return;
        }
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            return;
        };
        if !self.state.is_signed_in() {
            return;
        }
        self.settings_seq = self.settings_seq.wrapping_add(1);
        let seq = self.settings_seq;
        self.settings_loading = true;
        self.settings_error = None;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { hub.get_account_settings(&account) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if seq != this.settings_seq {
                    return;
                }
                this.settings_loading = false;
                match result {
                    Ok(mut settings) => {
                        if settings.proactive_cache.is_none() {
                            settings.proactive_cache = Some(ProactiveCacheKinds::default());
                        }
                        this.trace(serde_json::json!({
                            "event": "settings.load",
                            "autoDownloadMaxBytes": settings.auto_download_max_bytes,
                            "proactiveCache": settings.proactive_cache,
                        }));
                        this.account_settings = Some(settings);
                    }
                    Err(error) => {
                        this.trace(serde_json::json!({
                            "event": "settings.load.error",
                            "error": format!("{error:#}"),
                        }));
                        this.settings_error = Some(format!("Could not read settings: {error:#}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn toggle_cache_kind(&mut self, kind: &str, cx: &mut Context<Self>) {
        if self.settings_saving_kind.is_some() {
            return;
        }
        let (Some(hub), Some(account), Some(current)) = (
            self.hub.clone(),
            self.state.account.clone(),
            self.account_settings.clone(),
        ) else {
            return;
        };
        let Some(proactive) = current.proactive_cache.clone() else {
            return;
        };
        let next_proactive = proactive.toggled(kind);
        let next = AccountSettings {
            auto_download_max_bytes: current.auto_download_max_bytes,
            proactive_cache: Some(next_proactive.clone()),
        };
        self.account_settings = Some(next.clone());
        self.settings_saving_kind = Some(kind.to_owned());
        self.settings_error = None;
        self.trace(serde_json::json!({
            "event": "settings.save.request",
            "proactiveCache": next_proactive,
        }));
        let kind_owned = kind.to_owned();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { hub.update_account_settings(&account, &next) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.settings_saving_kind = None;
                match result {
                    Ok(saved) => {
                        let mut saved = saved;
                        if saved.proactive_cache.is_none() {
                            saved.proactive_cache = Some(next_proactive.clone());
                        }
                        this.account_settings = Some(saved.clone());
                        this.trace(serde_json::json!({
                            "event": "settings.save",
                            "kind": kind_owned,
                            "proactiveCache": saved.proactive_cache,
                        }));
                        this.status("Cache settings saved", cx);
                    }
                    Err(error) => {
                        this.account_settings = Some(current);
                        this.trace(serde_json::json!({
                            "event": "settings.save.error",
                            "kind": kind_owned,
                            "error": format!("{error:#}"),
                        }));
                        this.settings_error = Some(format!("Could not save settings: {error:#}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn request_purge(
        &mut self,
        seconds: Option<u64>,
        label: &str,
        cx: &mut Context<Self>,
    ) {
        if self.cache_purging {
            return;
        }
        self.purge_confirm = Some(PurgeConfirm {
            seconds,
            label: label.to_owned(),
        });
        cx.notify();
    }

    pub(super) fn cancel_purge(&mut self, cx: &mut Context<Self>) {
        self.purge_confirm = None;
        cx.notify();
    }

    pub(super) fn confirm_purge(&mut self, cx: &mut Context<Self>) {
        if self.cache_purging {
            return;
        }
        let Some(pending) = self.purge_confirm.take() else {
            return;
        };
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            return;
        };
        self.cache_purging = true;
        self.cache_purge_result = None;
        self.settings_error = None;
        self.trace(serde_json::json!({
            "event": "cache.purge.request",
            "olderThanSeconds": pending.seconds,
        }));
        cx.spawn(async move |this, cx| {
            let account_for_bg = account.clone();
            let seconds = pending.seconds;
            let result = cx
                .background_spawn(async move { hub.purge_media_cache(&account_for_bg, seconds) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.cache_purging = false;
                match result {
                    Ok(purged) => {
                        this.trace(serde_json::json!({
                            "event": "cache.purge",
                            "olderThanSeconds": pending.seconds,
                            "files": purged.files,
                            "bytes": purged.bytes,
                        }));
                        this.status(
                            if purged.files == 0 {
                                "No media cache to clear".to_owned()
                            } else {
                                format!(
                                    "Cleared {} cache files ({})",
                                    purged.files,
                                    format_bytes(purged.bytes)
                                )
                            },
                            cx,
                        );
                        this.cache_purge_result = Some(purged);
                    }
                    Err(error) => {
                        this.trace(serde_json::json!({
                            "event": "cache.purge.error",
                            "olderThanSeconds": pending.seconds,
                            "error": format!("{error:#}"),
                        }));
                        this.settings_error = Some(format!("Could not clear cache: {error:#}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn render_settings(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = cx.theme().colors;
        let category = self.settings_category;
        let nav = div()
            .w(px(210.))
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .border_r_1()
            .border_color(colors.border)
            .child(Label::new("Settings"))
            .child(
                Button::new("settings-account")
                    .label("Account & connection")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.select_settings_category(SettingsCategory::Account, cx)
                    })),
            )
            .child(
                Button::new("settings-cache")
                    .label("Media & cache")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.select_settings_category(SettingsCategory::Cache, cx)
                    })),
            )
            .child(
                Button::new("settings-ai")
                    .label("AI settings")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.select_settings_category(SettingsCategory::Ai, cx)
                    })),
            );
        let body: AnyElement = match category {
            SettingsCategory::Account => self.render_account_settings(cx).into_any_element(),
            SettingsCategory::Cache => self.render_cache_settings(cx).into_any_element(),
            SettingsCategory::Ai => self.render_ai_settings(cx).into_any_element(),
        };
        div()
            .flex()
            .flex_row()
            .flex_1()
            .min_h(px(0.))
            .child(nav)
            .child(
                div()
                    .id("settings-body")
                    .flex_1()
                    .min_w(px(0.))
                    .p_4()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .overflow_y_scrollbar()
                    .child(body),
            )
    }

    fn render_account_settings(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = cx.theme().colors;
        let summary = self
            .settings_account
            .clone()
            .or_else(|| self.state.account_summary.clone());
        let (title, details_lines, offline) = match summary {
            Some(summary) => {
                let title = summary
                    .alias
                    .clone()
                    .filter(|alias| !alias.trim().is_empty())
                    .or_else(|| summary.own_username.clone())
                    .unwrap_or_else(|| summary.id.clone());
                let mut lines = vec![
                    format!("Account ID: {}", summary.id),
                    format!(
                        "Own username: {}",
                        summary.own_username.as_deref().unwrap_or("—")
                    ),
                    format!(
                        "Connection: {}",
                        summary.connection.as_deref().unwrap_or("—")
                    ),
                    format!(
                        "Authenticated: {}",
                        if summary.authenticated { "yes" } else { "no" }
                    ),
                    format!(
                        "Saved login: {}",
                        if summary.saved_login { "yes" } else { "no" }
                    ),
                    format!(
                        "Offline mode: {}",
                        if summary.offline_mode {
                            "on (local cache only)"
                        } else {
                            "off"
                        }
                    ),
                    format!(
                        "Contact sync ready: {}",
                        if summary.contact_sync_ready {
                            "yes"
                        } else {
                            "no"
                        }
                    ),
                    format!(
                        "Native runtime: {}",
                        if summary.native_runtime { "yes" } else { "no" }
                    ),
                    format!(
                        "Storage mode: {}",
                        summary.storage_mode.as_deref().unwrap_or("—")
                    ),
                ];
                if let Some(alias) = summary
                    .alias
                    .as_deref()
                    .filter(|alias| !alias.trim().is_empty())
                {
                    lines.insert(1, format!("Alias: {alias}"));
                }
                (title, lines, summary.offline_mode)
            }
            None => (
                "No account selected".to_owned(),
                vec![
                    "Select or sign in to an account to change its connection settings.".to_owned(),
                ],
                false,
            ),
        };
        let signed_in = self.state.is_signed_in();
        let account_id = self.state.account.clone().unwrap_or_default();
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(div().text_xl().child(Label::new(title)))
            .child(
                div()
                    .text_sm()
                    .text_color(colors.muted_foreground)
                    .child(Label::new(format!(
                        "Account actions for {}",
                        self.state.account.as_deref().unwrap_or("—")
                    ))),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_3()
                    .rounded_md()
                    .border_1()
                    .border_color(colors.border)
                    .children(details_lines.into_iter().enumerate().map(|(index, line)| {
                        div().text_sm().child(
                            Label::new(line)
                                .id(SharedString::from(format!("account-detail-{index}"))),
                        )
                    })),
            )
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        Button::new("account-refresh")
                            .label(if self.account_refreshing {
                                "Refreshing…"
                            } else {
                                "Refresh account status"
                            })
                            .on_click(
                                cx.listener(|this, _, _, cx| this.refresh_account_status(cx)),
                            ),
                    )
                    .child(
                        Button::new("account-offline")
                            .label(if self.offline_toggling {
                                "Updating offline mode…"
                            } else if offline {
                                "Disable offline mode"
                            } else {
                                "Enable offline mode"
                            })
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_offline_mode(cx))),
                    )
                    .child(
                        Button::new("account-logout")
                            .label(if self.logging_out {
                                "Logging out…"
                            } else {
                                "Log out"
                            })
                            .on_click(cx.listener(|this, _, _, cx| this.logout_account(cx))),
                    ),
            )
            .when(!signed_in || account_id.is_empty(), |this| {
                this.child(
                    div()
                        .text_sm()
                        .text_color(colors.muted_foreground)
                        .child(Label::new(
                            "Sign in to refresh, change offline mode or log out.",
                        )),
                )
            })
            .child(
                div()
                    .text_xs()
                    .text_color(colors.muted_foreground)
                    .child(Label::new(
                        "Offline mode stops WeChat server requests and reads the local cache only.",
                    )),
            )
    }

    fn render_cache_settings(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = cx.theme().colors;
        let settings = self.account_settings.clone();
        let proactive = settings
            .as_ref()
            .and_then(|settings| settings.proactive_cache.clone());
        let max_bytes = settings
            .as_ref()
            .map(|settings| settings.auto_download_max_bytes)
            .unwrap_or(0);
        let purge_text = self.cache_purge_result.as_ref().map(|purged| {
            if purged.files == 0 {
                "No media cache needed clearing".to_owned()
            } else {
                format!(
                    "Cleared {} cache files · {}",
                    purged.files,
                    format_bytes(purged.bytes)
                )
            }
        });
        let confirm = self.purge_confirm.clone();
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .text_xl()
                    .child(Label::new("Media & cache")),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(colors.muted_foreground)
                    .child(Label::new(format!(
                        "Auto-download ceiling: {} bytes ({})",
                        max_bytes,
                        format_bytes(max_bytes)
                    ))),
            )
            .child(
                h_flex().gap_2().child(
                    Button::new("settings-reload")
                        .label(if self.settings_loading {
                            "Loading…"
                        } else {
                            "Reload settings"
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.cache_purge_result = None;
                            this.load_account_settings(true, cx);
                        })),
                ),
            )
            .when_some(self.settings_error.clone(), |this, error| {
                this.child(
                    div()
                        .text_sm()
                        .text_color(rgb(0xdc2626))
                        .child(Label::new(error)),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_3()
                    .rounded_md()
                    .border_1()
                    .border_color(colors.border)
                    .child(div().text_sm().child(Label::new("Proactive cache")))
                    .children(CACHE_KINDS.into_iter().map(|(key, label, hint)| {
                        let on = proactive
                            .as_ref()
                            .map(|cache| cache.get(key))
                            .unwrap_or(true);
                        let saving = self.settings_saving_kind.as_deref() == Some(key);
                        let key_owned = key.to_owned();
                        h_flex()
                            .justify_between()
                            .gap_3()
                            .py_1()
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .child(Label::new(label))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(colors.muted_foreground)
                                            .child(Label::new(hint)),
                                    ),
                            )
                            .child(
                                Button::new(SharedString::from(format!("cache-toggle-{key}")))
                                    .label(if saving {
                                        "Saving…"
                                    } else if on {
                                        "On"
                                    } else {
                                        "Off"
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.toggle_cache_kind(&key_owned, cx)
                                    })),
                            )
                    })),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_3()
                    .rounded_md()
                    .border_1()
                    .border_color(colors.border)
                    .child(div().text_sm().child(Label::new("Clear media cache")))
                    .child(
                        div()
                            .text_xs()
                            .text_color(colors.muted_foreground)
                            .child(Label::new(
                                "Only derived cache files are removed; chats and received messages stay.",
                            )),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .flex_wrap()
                            .children(CACHE_AGES.into_iter().map(|(label, seconds)| {
                                h_flex().child(
                                    Button::new(SharedString::from(format!(
                                        "cache-purge-{}",
                                        seconds
                                            .map(|value| value.to_string())
                                            .unwrap_or_else(|| "all".into())
                                    )))
                                    .label(label)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.request_purge(seconds, label, cx)
                                    })),
                                )
                            })),
                    )
                    .when(self.cache_purging, |this| {
                        this.child(
                            div()
                                .text_sm()
                                .text_color(colors.muted_foreground)
                                .child(Label::new("Clearing cache…")),
                        )
                    })
                    .when_some(purge_text, |this, text| {
                        this.child(div().text_sm().child(Label::new(text)))
                    }),
            )
            .when_some(confirm, |this, confirm| {
                this.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .p_3()
                        .rounded_md()
                        .border_1()
                        .border_color(rgb(0xf59e0b))
                        .child(
                            div()
                                .text_sm()
                                .child(Label::new(format!(
                                    "Clear cache older than {}? Only cache files are deleted; chats and media metadata stay.",
                                    confirm.label
                                ))),
                        )
                        .child(
                            h_flex()
                                .gap_2()
                                .child(
                                    Button::new("purge-cancel")
                                        .label("Cancel")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.cancel_purge(cx)
                                        })),
                                )
                                .child(
                                    Button::new("purge-confirm")
                                        .label("Clear")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.confirm_purge(cx)
                                        })),
                                ),
                        ),
                )
            })
    }
}
