//! Account, cache and AI settings panels plus account-level actions.

use super::*;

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

fn settings_card() -> Div {
    v_flex()
        .rounded(px(16.))
        .border_1()
        .border_color(theme::border())
        .bg(theme::panel())
        .shadow_sm()
}

fn settings_section_header(icon: IconName, title: String) -> impl IntoElement {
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

fn settings_detail_shell(icon: IconName, label: String) -> Div {
    v_flex()
        .flex_1()
        .min_w(px(0.))
        .gap(px(5.))
        .p(px(10.))
        .rounded(px(12.))
        .border_1()
        .border_color(theme::border())
        .bg(theme::panel_soft())
        .child(
            h_flex()
                .gap(px(6.))
                .child(
                    Icon::new(icon)
                        .size(px(13.))
                        .text_color(theme::muted_soft()),
                )
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(theme::muted())
                        .child(label),
                ),
        )
}

fn settings_detail_tile(
    icon: IconName,
    label: String,
    value: String,
    id: &'static str,
) -> impl IntoElement {
    settings_detail_shell(icon, label)
        .id(SharedString::from(id))
        .child(
            div()
                .w_full()
                .truncate()
                .text_size(px(12.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::text())
                .child(value),
        )
}

fn settings_flag_tile(
    icon: IconName,
    label: String,
    on: bool,
    id: &'static str,
) -> impl IntoElement {
    settings_detail_shell(icon, label)
        .id(SharedString::from(id))
        .child(
            h_flex()
                .gap(px(5.))
                .child(
                    Icon::new(if on {
                        IconName::CircleCheck
                    } else {
                        IconName::CircleX
                    })
                    .size(px(13.))
                    .text_color(if on {
                        theme::success()
                    } else {
                        theme::muted_soft()
                    }),
                )
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if on { theme::text() } else { theme::muted() })
                        .child(if on { i18n::t("Yes") } else { i18n::t("No") }),
                ),
        )
}

fn settings_chip(
    icon: IconName,
    label: String,
    text: Hsla,
    bg: Hsla,
    border: Hsla,
) -> impl IntoElement {
    h_flex()
        .gap(px(4.))
        .px(px(8.))
        .py(px(3.))
        .rounded_full()
        .border_1()
        .border_color(border)
        .bg(bg)
        .child(Icon::new(icon).size(px(11.5)).text_color(text))
        .child(
            div()
                .text_size(px(10.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(text)
                .child(label),
        )
}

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
        self.ai_archived_open = false;
        self.support.reset_for_account(account);
        self.moments.reset_for_account(account);
    }

    pub(super) fn select_settings_category(
        &mut self,
        category: SettingsCategory,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sync_bubble_color_inputs(window, cx);
        self.settings_category = category;
        match category {
            SettingsCategory::Account => self.load_settings_account(cx),
            SettingsCategory::Cache => {
                self.load_settings_account(cx);
                self.load_account_settings(false, cx);
            }
            SettingsCategory::Ai => self.ensure_ai_config(false, cx),
            SettingsCategory::Appearance
            | SettingsCategory::Bubble
            | SettingsCategory::Language => {}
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
                        this.remember_account_summary(&summary);
                        this.settings_account = Some(summary);
                        cx.notify();
                    }
                    Err(error) => {
                        this.trace(serde_json::json!({
                            "event": "account.detail.error",
                            "error": format!("{error:#}"),
                        }));
                        this.status(
                            trf!("Account refresh failed: {}", user_error_detail(&error)),
                            cx,
                        );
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
            self.status(i18n::t("No account to refresh"), cx);
            return;
        };
        if !self.state.is_signed_in() {
            self.load_accounts(cx);
            return;
        }
        self.account_refreshing = true;
        self.status(i18n::t("Refreshing account status…"), cx);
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
                            trf!(
                                "Account {} refreshed ({})",
                                account_display_name(&summary),
                                summary.connection.clone().unwrap_or_else(|| {
                                    if authenticated {
                                        "online".to_owned()
                                    } else {
                                        i18n::t("signed out")
                                    }
                                })
                            ),
                            cx,
                        );
                        if this.state.account.as_deref() == Some(summary.id.as_str()) {
                            this.state.account_authenticated = authenticated;
                            this.state.account_summary = Some(summary.clone());
                            this.remember_account_summary(&summary);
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
                        this.status(
                            trf!("Refresh account failed: {}", user_error_detail(&error)),
                            cx,
                        );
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
            self.status(i18n::t("No account to update"), cx);
            return;
        };
        if !self.state.is_signed_in() {
            self.status(i18n::t("Sign in before changing offline mode"), cx);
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
            trf!(
                "{} offline mode…",
                if enabled {
                    i18n::t("Enabling")
                } else {
                    i18n::t("Disabling")
                }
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
                            trf!(
                                "Offline mode {}",
                                if summary.offline_mode {
                                    i18n::t("enabled")
                                } else {
                                    i18n::t("disabled")
                                }
                            ),
                            cx,
                        );
                        this.state.account_authenticated = summary.authenticated;
                        this.state.account_summary = Some(summary.clone());
                        this.remember_account_summary(&summary);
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
                        this.status(
                            trf!("Offline mode failed: {}", user_error_detail(&error)),
                            cx,
                        );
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
            self.status(i18n::t("No account to log out"), cx);
            return;
        };
        if !self.state.is_signed_in() {
            self.status(i18n::t("Account is not signed in"), cx);
            return;
        }
        self.logging_out = true;
        self.status(i18n::t("Logging out…"), cx);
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
                        let display = this
                            .state
                            .account_summary
                            .as_ref()
                            .map(account_display_name)
                            .unwrap_or_else(|| i18n::t("WeChat account"));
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
                        if let Some(summary) = this.state.account_summary.clone() {
                            this.remember_account_summary(&summary);
                        }
                        this.settings_account = None;
                        this.status(trf!("Logged out {}", display), cx);
                        this.load_accounts(cx);
                    }
                    Err(error) => {
                        this.trace(serde_json::json!({
                            "event": "account.logout.error",
                            "account": account,
                            "error": format!("{error:#}"),
                        }));
                        this.status(trf!("Logout failed: {}", user_error_detail(&error)), cx);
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
                        this.settings_error = Some(trf!(
                            "Could not read settings: {}",
                            user_error_detail(&error)
                        ));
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
                        this.status(i18n::t("Cache settings saved"), cx);
                    }
                    Err(error) => {
                        this.account_settings = Some(current);
                        this.trace(serde_json::json!({
                            "event": "settings.save.error",
                            "kind": kind_owned,
                            "error": format!("{error:#}"),
                        }));
                        this.settings_error = Some(trf!(
                            "Could not save settings: {}",
                            user_error_detail(&error)
                        ));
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
                                i18n::t("No media cache to clear").to_owned()
                            } else {
                                trf!(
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
                        this.settings_error =
                            Some(trf!("Could not clear cache: {}", user_error_detail(&error)));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn render_settings(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let category = self.settings_category;
        let viewport_width = f32::from(window.viewport_size().width);
        let compact = viewport_width < 1120.;
        let narrow = viewport_width < 640.;
        let nav_width = if narrow {
            148.
        } else if viewport_width < 900. {
            180.
        } else if compact {
            196.
        } else {
            232.
        };
        let body_px = if narrow {
            12.
        } else if compact {
            18.
        } else {
            26.
        };
        let signed_in = self.state.is_signed_in();
        let nav_item = |category: SettingsCategory,
                        id: &'static str,
                        icon: IconName,
                        label: String,
                        cx: &mut Context<Self>| {
            let active = self.settings_category == category;
            h_flex()
                .id(id)
                .w_full()
                .h(px(36.))
                .px(px(10.))
                .gap(px(9.))
                .rounded(px(10.))
                .cursor_pointer()
                .text_size(px(12.5))
                .when(active, |this| {
                    this.bg(theme::accent_soft())
                        .text_color(theme::accent())
                        .font_weight(FontWeight::SEMIBOLD)
                })
                .when(!active, |this| {
                    this.text_color(theme::muted())
                        .hover(|style| style.bg(theme::panel_hover()))
                })
                .child(Icon::new(icon).size(px(16.)).text_color(if active {
                    theme::accent()
                } else {
                    theme::muted()
                }))
                .child(label)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.select_settings_category(category, window, cx)
                }))
        };
        let nav = v_flex()
            .w(px(nav_width))
            .h_full()
            .p(px(if narrow { 10. } else { 14. }))
            .gap(px(4.))
            .border_r_1()
            .border_color(theme::border())
            .bg(theme::panel())
            .child(
                div()
                    .px(px(6.))
                    .pb(px(10.))
                    .text_size(px(22.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(theme::text())
                    .child(i18n::t("Settings")),
            )
            .child(nav_item(
                SettingsCategory::Account,
                "settings-account",
                IconName::CircleUser,
                i18n::t("Account & connection"),
                cx,
            ))
            .child(nav_item(
                SettingsCategory::Appearance,
                "settings-appearance",
                IconName::Palette,
                i18n::t("Appearance"),
                cx,
            ))
            .child(nav_item(
                SettingsCategory::Bubble,
                "settings-bubble",
                IconName::MessageSquare,
                i18n::t("Bubble style"),
                cx,
            ))
            .child(nav_item(
                SettingsCategory::Cache,
                "settings-cache",
                IconName::HardDrive,
                i18n::t("Media & cache"),
                cx,
            ))
            .child(nav_item(
                SettingsCategory::Ai,
                "settings-ai",
                IconName::Sparkles,
                i18n::t("AI settings"),
                cx,
            ))
            .child(nav_item(
                SettingsCategory::Language,
                "settings-language",
                IconName::Languages,
                i18n::t("Language"),
                cx,
            ))
            .child(div().flex_1())
            .when(!signed_in, |this| {
                this.child(
                    Button::new("settings-back-to-sign-in")
                        .label(i18n::t("Back to sign in"))
                        .icon(IconName::ChevronLeft)
                        .outline()
                        .w_full()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.set_active_view(RailView::Chats, cx);
                        })),
                )
            });
        let body: AnyElement = match category {
            SettingsCategory::Account => self
                .render_account_settings(viewport_width, cx)
                .into_any_element(),
            SettingsCategory::Appearance => self.render_appearance_settings(cx).into_any_element(),
            SettingsCategory::Bubble => self.render_bubble_settings(cx).into_any_element(),
            SettingsCategory::Cache => self.render_cache_settings(cx).into_any_element(),
            SettingsCategory::Ai => self.render_ai_settings(cx).into_any_element(),
            SettingsCategory::Language => self.render_language_settings(cx).into_any_element(),
        };
        div()
            .flex()
            .flex_row()
            .flex_1()
            .min_h(px(0.))
            .bg(theme::background())
            .child(nav)
            .child(
                v_flex()
                    .id("settings-body")
                    .flex_1()
                    .min_w(px(0.))
                    .min_h(px(0.))
                    .overflow_y_scrollbar()
                    .items_center()
                    .child(
                        v_flex()
                            .w_full()
                            .max_w(px(840.))
                            .px(px(body_px))
                            .py(px(22.))
                            .gap(px(14.))
                            .child(body),
                    ),
            )
    }

    fn render_language_settings(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = cx.theme().colors;
        let current = i18n::locale();
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .text_xl()
                    .child(Label::new(i18n::t("Interface language"))),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(colors.muted_foreground)
                    .child(Label::new(i18n::t(
                        "The window, tray menu and desktop notifications update immediately.",
                    ))),
            )
            .child(
                v_flex()
                    .gap_2()
                    .p_3()
                    .rounded_md()
                    .border_1()
                    .border_color(colors.border)
                    .children(Locale::ALL.into_iter().map(|locale| {
                        let active = current == locale;
                        let label = locale.label().to_owned();
                        Button::new(SharedString::from(format!(
                            "language-option-{}",
                            locale.as_str()
                        )))
                        .label(if active { trf!("• {}", label) } else { label })
                        .when(active, |this| this.primary())
                        .w_full()
                        .justify_center()
                        .on_click(cx.listener(
                            move |this, _, window, cx| this.set_locale(locale, window, cx),
                        ))
                    })),
            )
    }

    pub(super) fn set_theme_mode(&mut self, light: bool, cx: &mut Context<Self>) {
        let mode = if light { "light" } else { "dark" };
        if self.ui_settings.theme_mode == mode {
            return;
        }
        self.ui_settings.theme_mode = mode.to_owned();
        self.apply_appearance(cx);
    }

    pub(super) fn set_theme_id(&mut self, id: &'static str, cx: &mut Context<Self>) {
        if self.ui_settings.theme_id == id {
            return;
        }
        self.ui_settings.theme_id = id.to_owned();
        self.apply_appearance(cx);
    }

    /// Re-applies the palette to GPUI Kit's theme and saves the appearance
    /// settings. Mode or interface-colour changes repaint every widget.
    fn apply_appearance(&mut self, cx: &mut Context<Self>) {
        theme::apply_settings(&self.ui_settings, cx);
        ui_settings::save(&self.ui_settings);
        cx.refresh_windows();
        cx.notify();
    }

    /// Bubble-only changes affect message fills, text colours and font size;
    /// the fixed component palette is untouched, so redrawing is enough.
    pub(super) fn set_bubble_font_size(&mut self, value: f32, cx: &mut Context<Self>) {
        let size = ((value * 2.0).round() / 2.0).clamp(
            ui_settings::MIN_BUBBLE_FONT_SIZE,
            ui_settings::MAX_BUBBLE_FONT_SIZE,
        );
        if (self.ui_settings.bubble_font_size - size).abs() < f32::EPSILON {
            return;
        }
        self.ui_settings.bubble_font_size = size;
        theme::sync_state(&self.ui_settings);
        ui_settings::save(&self.ui_settings);
        cx.notify();
    }

    pub(super) fn bubble_color_edited(&mut self, outgoing: bool, cx: &mut Context<Self>) {
        let value = {
            let input = if outgoing {
                &self.bubble_out_input
            } else {
                &self.bubble_in_input
            };
            input.read(cx).value().trim().to_owned()
        };
        if value.is_empty() {
            self.apply_bubble_color(outgoing, String::new());
            cx.notify();
            return;
        }
        let normalized = ui_settings::normalize_hex_color(&value);
        if !normalized.is_empty() {
            self.apply_bubble_color(outgoing, normalized);
            cx.notify();
        }
    }

    /// Leaving or confirming the hex field drops invalid partial input and
    /// rewrites the field to the colour that is actually in effect.
    pub(super) fn bubble_color_committed(
        &mut self,
        outgoing: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let canonical = if outgoing {
            self.ui_settings.bubble_out_color.clone()
        } else {
            self.ui_settings.bubble_in_color.clone()
        };
        let input = if outgoing {
            &self.bubble_out_input
        } else {
            &self.bubble_in_input
        };
        input.update(cx, |state, cx| state.set_value(canonical, window, cx));
    }

    pub(super) fn set_bubble_color(
        &mut self,
        outgoing: bool,
        color: String,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.apply_bubble_color(outgoing, color);
        if let Some(window) = window {
            self.sync_bubble_color_inputs(window, cx);
        }
        cx.notify();
    }

    fn apply_bubble_color(&mut self, outgoing: bool, color: String) {
        let slot = if outgoing {
            &mut self.ui_settings.bubble_out_color
        } else {
            &mut self.ui_settings.bubble_in_color
        };
        if *slot == color {
            return;
        }
        *slot = color;
        theme::sync_state(&self.ui_settings);
        ui_settings::save(&self.ui_settings);
    }

    fn sync_bubble_color_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let incoming = self.ui_settings.bubble_in_color.clone();
        let outgoing = self.ui_settings.bubble_out_color.clone();
        self.bubble_in_input
            .update(cx, |state, cx| state.set_value(incoming, window, cx));
        self.bubble_out_input
            .update(cx, |state, cx| state.set_value(outgoing, window, cx));
    }

    fn render_appearance_settings(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = cx.theme().colors;
        let light = self.ui_settings.is_light();
        let active_theme = self.ui_settings.theme().id;
        let mode_button = |id: &'static str,
                           label: String,
                           target_light: bool,
                           cx: &mut Context<Self>| {
            let active = light == target_light;
            Button::new(id)
                .label(label)
                .when(active, |this| this.primary())
                .when(!active, |this| this.outline())
                .on_click(cx.listener(move |this, _, _, cx| this.set_theme_mode(target_light, cx)))
        };

        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(div().text_xl().child(Label::new(i18n::t("Appearance"))))
            .child(
                div()
                    .text_sm()
                    .text_color(colors.muted_foreground)
                    .child(Label::new(i18n::t("Only affects this device's interface."))),
            )
            .child(
                v_flex()
                    .gap_2()
                    .p_3()
                    .rounded_md()
                    .border_1()
                    .border_color(colors.border)
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(Label::new(i18n::t("Theme mode"))),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .child(mode_button(
                                "appearance-mode-dark",
                                i18n::t("Dark"),
                                false,
                                cx,
                            ))
                            .child(mode_button(
                                "appearance-mode-light",
                                i18n::t("Light"),
                                true,
                                cx,
                            )),
                    ),
            )
            .child(
                v_flex()
                    .gap_2()
                    .p_3()
                    .rounded_md()
                    .border_1()
                    .border_color(colors.border)
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(Label::new(i18n::t("Interface color"))),
                    )
                    .child(h_flex().gap_3().flex_wrap().items_start().children(
                        ui_settings::UI_THEMES.iter().copied().map(|preset| {
                            let selected = preset.id == active_theme;
                            v_flex()
                                .id(SharedString::from(format!(
                                    "appearance-theme-{}",
                                    preset.id
                                )))
                                .items_center()
                                .gap(px(6.))
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_theme_id(preset.id, cx)
                                }))
                                .child(
                                    div()
                                        .size(px(34.))
                                        .rounded_full()
                                        .border_2()
                                        .border_color(if selected {
                                            theme::text()
                                        } else {
                                            colors.border
                                        })
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .bg(linear_gradient(
                                            135.,
                                            linear_color_stop(
                                                theme::color(preset.bubble_start),
                                                0.,
                                            ),
                                            linear_color_stop(theme::color(preset.bubble_end), 1.),
                                        ))
                                        .when(selected, |this| {
                                            this.child(
                                                Icon::new(IconName::Check)
                                                    .size(px(16.))
                                                    .text_color(theme::white()),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .when(selected, |this| this.text_color(theme::text()))
                                        .when(!selected, |this| {
                                            this.text_color(colors.muted_foreground)
                                        })
                                        .child(Label::new(i18n::t(preset.label))),
                                )
                        }),
                    )),
            )
    }

    fn render_bubble_settings(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = cx.theme().colors;
        let custom_in = self.ui_settings.bubble_in_rgb();
        let custom_out = self.ui_settings.bubble_out_rgb();
        let effective_in = theme::bubble_in_base();
        let effective_out = theme::bubble_out_start();
        let font_size = self.ui_settings.bubble_font_size;

        let color_row = |label: String,
                         presets: &'static [u32],
                         outgoing: bool,
                         custom: Option<u32>,
                         effective: u32,
                         input: &Entity<InputState>,
                         cx: &mut Context<Self>| {
            let prefix = if outgoing { "out" } else { "in" };
            v_flex()
                .gap(px(8.))
                .child(
                    div()
                        .text_sm()
                        .text_color(colors.muted_foreground)
                        .child(Label::new(label)),
                )
                .child(
                    h_flex()
                        .gap(px(8.))
                        .items_center()
                        .flex_wrap()
                        .children(presets.iter().map(|&rgb| {
                            let selected = custom == Some(rgb);
                            div()
                                .id(SharedString::from(format!("bubble-{}-{:06x}", prefix, rgb)))
                                .size(px(24.))
                                .rounded_full()
                                .cursor_pointer()
                                .border_2()
                                .border_color(if selected {
                                    theme::accent()
                                } else {
                                    colors.border
                                })
                                .bg(theme::color(rgb))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.set_bubble_color(
                                        outgoing,
                                        ui_settings::hex_string(rgb),
                                        Some(window),
                                        cx,
                                    )
                                }))
                        }))
                        .child(
                            h_flex()
                                .gap(px(6.))
                                .items_center()
                                .child(
                                    div()
                                        .size(px(22.))
                                        .rounded(px(6.))
                                        .border_1()
                                        .border_color(colors.border)
                                        .bg(theme::color(effective)),
                                )
                                .child(Input::new(input).w(px(156.))),
                        )
                        .child(
                            Button::new(SharedString::from(format!("bubble-{prefix}-auto")))
                                .label(i18n::t("Auto"))
                                .when(custom.is_none(), |this| this.primary())
                                .when(custom.is_some(), |this| this.outline())
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.set_bubble_color(outgoing, String::new(), Some(window), cx)
                                })),
                        ),
                )
        };

        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(div().text_xl().child(Label::new(i18n::t("Bubble style"))))
            .child(
                div()
                    .text_sm()
                    .text_color(colors.muted_foreground)
                    .child(Label::new(i18n::t("Only affects this device's interface."))),
            )
            .child(
                v_flex()
                    .gap_3()
                    .p_3()
                    .rounded_md()
                    .border_1()
                    .border_color(colors.border)
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(Label::new(i18n::t("Bubble colors"))),
                    )
                    .child(color_row(
                        i18n::t("Them"),
                        &ui_settings::INCOMING_PRESETS,
                        false,
                        custom_in,
                        effective_in,
                        &self.bubble_in_input,
                        cx,
                    ))
                    .child(color_row(
                        i18n::t("You"),
                        &ui_settings::OUTGOING_PRESETS,
                        true,
                        custom_out,
                        effective_out,
                        &self.bubble_out_input,
                        cx,
                    )),
            )
            .child(
                v_flex()
                    .gap_2()
                    .p_3()
                    .rounded_md()
                    .border_1()
                    .border_color(colors.border)
                    .child(
                        h_flex()
                            .justify_between()
                            .items_center()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(Label::new(i18n::t("Bubble font size"))),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(colors.muted_foreground)
                                    .child(Label::new(format!("{font_size:.1}px"))),
                            ),
                    )
                    .child(
                        Slider::new(&self.bubble_font_slider)
                            .accessibility_label(i18n::t("Bubble font size"))
                            .w_full(),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(colors.muted_foreground)
                            .child(Label::new(i18n::t("12–18px, adjustable in 0.5px steps"))),
                    ),
            )
    }

    fn render_account_settings(
        &self,
        viewport_width: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let compact = viewport_width < 1120.;
        let tight = viewport_width < 860.;
        let narrow = viewport_width < 640.;
        let summary = self
            .settings_account
            .clone()
            .or_else(|| self.state.account_summary.clone());
        let signed_in = self.state.is_signed_in();
        let view = cx.entity();

        let title_block = v_flex()
            .flex_1()
            .min_w(px(0.))
            .gap(px(4.))
            .child(
                div()
                    .text_size(px(23.))
                    .font_weight(FontWeight::BOLD)
                    .line_height(relative(1.25))
                    .text_color(theme::text())
                    .child(i18n::t("Account & connection")),
            )
            .child(
                div()
                    .text_size(px(12.5))
                    .line_height(relative(1.5))
                    .text_color(theme::muted())
                    .child(i18n::t(
                        "Manage sign-in, connection and offline behavior for this account.",
                    )),
            );
        let header = h_flex()
            .w_full()
            .justify_between()
            .items_start()
            .gap(px(12.))
            .child(title_block);

        let Some(summary) = summary else {
            return v_flex()
                .w_full()
                .gap(px(14.))
                .child(header)
                .child(
                    v_flex()
                        .w_full()
                        .items_center()
                        .gap(px(10.))
                        .px(px(20.))
                        .py(px(52.))
                        .rounded(px(18.))
                        .border_1()
                        .border_color(theme::border())
                        .bg(theme::panel())
                        .child(
                            div()
                                .size(px(56.))
                                .rounded(px(18.))
                                .bg(theme::accent_soft())
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    Icon::new(IconName::CircleUser)
                                        .size(px(26.))
                                        .text_color(theme::accent()),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(15.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme::text())
                                .child(i18n::t("No account selected")),
                        )
                        .child(
                            div()
                                .max_w(px(340.))
                                .text_center()
                                .text_size(px(12.))
                                .line_height(relative(1.6))
                                .text_color(theme::muted())
                                .child(i18n::t(
                                    "Select or sign in to an account to change its connection settings.",
                                )),
                        ),
                );
        };

        let display = account_display_name(&summary);
        let connection = connection_label(summary.connection.as_deref(), summary.authenticated);
        let offline = self
            .state
            .account_summary
            .as_ref()
            .map(|account| account.offline_mode)
            .unwrap_or(summary.offline_mode);
        let tone = account_connection_tone(
            summary.connection.as_deref(),
            summary.authenticated,
            offline,
            self.login_busy && signed_in,
        );
        let alias = summary
            .alias
            .clone()
            .filter(|alias| !alias.trim().is_empty());
        let username = summary
            .own_username
            .clone()
            .filter(|name| !name.trim().is_empty());
        let subtitle = match username.as_deref() {
            Some(username) => format!("@{username}"),
            None if alias.is_some() => i18n::t("No WeChat ID yet"),
            None => i18n::t("No alias or WeChat ID yet"),
        };

        let status_pill = h_flex()
            .flex_shrink_0()
            .gap(px(6.))
            .px(px(10.))
            .py(px(5.))
            .rounded_full()
            .border_1()
            .border_color(theme::border())
            .bg(theme::panel())
            .child(div().size(px(7.)).rounded_full().bg(tone))
            .child(
                div()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::text_soft())
                    .child(connection.clone()),
            );
        let header = header.when(!narrow, |this| this.child(status_pill));
        let avatar_size = if narrow {
            48.
        } else if tight {
            56.
        } else {
            68.
        };
        let avatar_font = if narrow {
            18.
        } else if tight {
            20.
        } else {
            24.
        };
        let presence_size = if narrow { 14. } else { 17. };
        let name_font = if narrow { 18. } else { 20. };
        let avatar_identity = account_own_username(&summary)
            .map(|username| (summary.id.clone(), username.to_owned()));

        let hero = div()
            .relative()
            .w_full()
            .overflow_hidden()
            .rounded(px(18.))
            .border_1()
            .border_color(theme::accent_alpha(0.24))
            .bg(linear_gradient(
                120.,
                linear_color_stop(theme::accent_soft(), 0.),
                linear_color_stop(theme::panel(), 0.72),
            ))
            .child(
                div()
                    .absolute()
                    .right(px(-42.))
                    .top(px(-64.))
                    .size(px(192.))
                    .rounded_full()
                    .bg(theme::accent_alpha(0.07)),
            )
            .child(
                div()
                    .absolute()
                    .right(px(74.))
                    .bottom(px(-76.))
                    .size(px(128.))
                    .rounded_full()
                    .bg(theme::accent_alpha(0.05)),
            )
            .child(
                h_flex()
                    .relative()
                    .w_full()
                    .gap(px(if narrow { 12. } else { 16. }))
                    .p(px(if narrow {
                        14.
                    } else if tight {
                        16.
                    } else {
                        20.
                    }))
                    .child(
                        div()
                            .relative()
                            .flex_shrink_0()
                            .size(px(avatar_size))
                            .child(self.render_avatar(
                                avatar_identity.as_ref(),
                                &display,
                                avatar_size,
                                avatar_font,
                            ))
                            .child(
                                div()
                                    .absolute()
                                    .right(px(-2.))
                                    .bottom(px(-2.))
                                    .size(px(presence_size))
                                    .rounded_full()
                                    .bg(tone)
                                    .border_2()
                                    .border_color(theme::panel()),
                            ),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w(px(0.))
                            .gap(px(7.))
                            .child(
                                h_flex()
                                    .gap(px(8.))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(name_font))
                                            .font_weight(FontWeight::BOLD)
                                            .line_height(relative(1.2))
                                            .text_color(theme::text())
                                            .child(display.clone()),
                                    )
                                    .when(summary.saved_login && !tight, |this| {
                                        this.child(
                                            h_flex()
                                                .flex_shrink_0()
                                                .gap(px(4.))
                                                .px(px(7.))
                                                .py(px(2.))
                                                .rounded_full()
                                                .border_1()
                                                .border_color(theme::border())
                                                .bg(theme::panel_elevated())
                                                .child(
                                                    Icon::new(IconName::KeyRound)
                                                        .size(px(11.))
                                                        .text_color(theme::muted()),
                                                )
                                                .child(
                                                    div()
                                                        .text_size(px(10.5))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(theme::muted())
                                                        .child(i18n::t("Saved login")),
                                                ),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.5))
                                    .text_color(theme::muted())
                                    .child(subtitle),
                            )
                            .child(
                                h_flex()
                                    .gap(px(6.))
                                    .flex_wrap()
                                    .pt(px(2.))
                                    .child(
                                        h_flex()
                                            .gap(px(6.))
                                            .px(px(9.))
                                            .py(px(4.))
                                            .rounded_full()
                                            .border_1()
                                            .border_color(theme::border())
                                            .bg(theme::panel_elevated())
                                            .child(div().size(px(7.)).rounded_full().bg(tone))
                                            .child(
                                                div()
                                                    .text_size(px(11.5))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(theme::text_soft())
                                                    .child(connection.clone()),
                                            ),
                                    )
                                    .when(tight && summary.saved_login, |this| {
                                        this.child(settings_chip(
                                            IconName::KeyRound,
                                            i18n::t("Saved login"),
                                            theme::muted(),
                                            theme::panel_elevated(),
                                            theme::border(),
                                        ))
                                    })
                                    .when(offline, |this| {
                                        this.child(settings_chip(
                                            IconName::WifiOff,
                                            i18n::t("Offline mode"),
                                            theme::warning_text(),
                                            theme::warning_alpha(0.14),
                                            theme::warning_alpha(0.26),
                                        ))
                                    }),
                            ),
                    )
                    .when(!tight, |this| {
                        this.child(
                            Icon::new(if offline {
                                IconName::WifiOff
                            } else {
                                IconName::Wifi
                            })
                            .size(px(56.))
                            .text_color(theme::accent_alpha(0.16)),
                        )
                    }),
            );

        let username_tile = settings_detail_tile(
            IconName::AtSign,
            i18n::t("WeChat ID"),
            username.unwrap_or_else(|| "—".to_owned()),
            "account-detail-username",
        )
        .into_any_element();
        let alias_tile = settings_detail_tile(
            IconName::SquarePen,
            i18n::t("Alias"),
            alias.unwrap_or_else(|| "—".to_owned()),
            "account-detail-alias",
        )
        .into_any_element();
        let storage_tile = settings_detail_tile(
            IconName::Database,
            i18n::t("Storage mode"),
            summary
                .storage_mode
                .clone()
                .filter(|mode| !mode.trim().is_empty())
                .unwrap_or_else(|| "—".to_owned()),
            "account-detail-storage",
        )
        .into_any_element();
        let saved_login_flag = settings_flag_tile(
            IconName::KeyRound,
            i18n::t("Saved login"),
            summary.saved_login,
            "account-detail-saved-login",
        )
        .into_any_element();
        let sync_flag = settings_flag_tile(
            IconName::ContactRound,
            i18n::t("Contact sync ready"),
            summary.contact_sync_ready,
            "account-detail-sync",
        )
        .into_any_element();
        let runtime_flag = settings_flag_tile(
            IconName::Cpu,
            i18n::t("Native runtime"),
            summary.native_runtime,
            "account-detail-runtime",
        )
        .into_any_element();
        let details_grid: AnyElement = if tight {
            v_flex()
                .gap(px(8.))
                .child(username_tile)
                .child(alias_tile)
                .child(storage_tile)
                .child(saved_login_flag)
                .child(sync_flag)
                .child(runtime_flag)
                .into_any_element()
        } else {
            v_flex()
                .gap(px(8.))
                .child(
                    h_flex()
                        .items_stretch()
                        .gap(px(8.))
                        .child(username_tile)
                        .child(alias_tile),
                )
                .child(
                    h_flex()
                        .items_stretch()
                        .gap(px(8.))
                        .child(storage_tile)
                        .child(saved_login_flag),
                )
                .child(
                    h_flex()
                        .items_stretch()
                        .gap(px(8.))
                        .child(sync_flag)
                        .child(runtime_flag),
                )
                .into_any_element()
        };

        let details_card = settings_card()
            .when(!compact, |this| this.flex_1())
            .when(compact, |this| this.w_full())
            .min_w(px(0.))
            .gap(px(12.))
            .p(px(16.))
            .child(settings_section_header(
                IconName::CircleUser,
                i18n::t("Account details"),
            ))
            .child(details_grid);

        let connection_card = settings_card()
            .w_full()
            .gap(px(12.))
            .p(px(16.))
            .child(settings_section_header(
                IconName::Wifi,
                i18n::t("Connection & offline mode"),
            ))
            .child(
                h_flex()
                    .gap(px(10.))
                    .p(px(11.))
                    .rounded(px(12.))
                    .border_1()
                    .border_color(theme::border())
                    .bg(theme::panel_soft())
                    .child(
                        div()
                            .size(px(34.))
                            .flex_shrink_0()
                            .rounded(px(10.))
                            .border_1()
                            .border_color(theme::border())
                            .bg(theme::panel_elevated())
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                Icon::new(if offline {
                                    IconName::WifiOff
                                } else {
                                    IconName::Wifi
                                })
                                .size(px(16.))
                                .text_color(tone),
                            ),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w(px(0.))
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(theme::muted())
                                    .child(i18n::t("Connection status")),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme::text())
                                    .child(connection),
                            ),
                    )
                    .child(div().size(px(8.)).rounded_full().bg(tone)),
            )
            .child(
                h_flex()
                    .items_start()
                    .gap(px(10.))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w(px(0.))
                            .gap(px(3.))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme::text())
                                    .child(i18n::t("Offline mode")),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .line_height(relative(1.5))
                                    .text_color(theme::muted())
                                    .child(i18n::t(
                                        "Offline mode stops WeChat server requests and reads the local cache only.",
                                    )),
                            )
                            .when(self.offline_toggling, |this| {
                                this.child(
                                    div()
                                        .text_size(px(11.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme::warning_text())
                                        .child(i18n::t("Updating offline mode…")),
                                )
                            }),
                    )
                    .child(
                        Switch::new("account-offline-switch")
                            .checked(offline)
                            .disabled(!signed_in || self.offline_toggling)
                            .accessibility_label(i18n::t("Offline mode"))
                            .on_change(move |checked, _, cx| {
                                let checked = *checked;
                                view.update(cx, |this, cx| {
                                    let current = this
                                        .state
                                        .account_summary
                                        .as_ref()
                                        .is_some_and(|account| account.offline_mode);
                                    if checked != current && !this.offline_toggling {
                                        this.toggle_offline_mode(cx);
                                    }
                                });
                            }),
                    ),
            )
            .when(!signed_in, |this| {
                this.child(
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
                                    "Sign in to refresh, change offline mode or log out.",
                                )),
                        ),
                )
            });

        let actions_card = settings_card()
            .w_full()
            .gap(px(12.))
            .p(px(16.))
            .child(settings_section_header(
                IconName::SlidersHorizontal,
                i18n::t("Account actions"),
            ))
            .child(
                v_flex()
                    .gap(px(8.))
                    .child(
                        Button::new("settings-account-refresh")
                            .label(if self.account_refreshing {
                                i18n::t("Refreshing…")
                            } else {
                                i18n::t("Refresh account status")
                            })
                            .icon(IconName::RefreshCw)
                            .outline()
                            .w_full()
                            .justify_center()
                            .disabled(!signed_in || self.account_refreshing)
                            .on_click(
                                cx.listener(|this, _, _, cx| this.refresh_account_status(cx)),
                            ),
                    )
                    .child(
                        Button::new("settings-account-logout")
                            .label(if self.logging_out {
                                i18n::t("Logging out…")
                            } else {
                                i18n::t("Log out")
                            })
                            .icon(IconName::LogOut)
                            .outline()
                            .when(signed_in, |this| {
                                this.border_color(theme::with_alpha(0xf87171, 0.28))
                                    .bg(theme::with_alpha(0xf87171, 0.08))
                                    .text_color(theme::danger_text())
                            })
                            .w_full()
                            .justify_center()
                            .disabled(!signed_in || self.logging_out)
                            .on_click(cx.listener(|this, _, _, cx| this.logout_account(cx))),
                    ),
            );

        let cards: AnyElement = if compact {
            v_flex()
                .w_full()
                .gap(px(14.))
                .child(details_card)
                .child(connection_card)
                .child(actions_card)
                .into_any_element()
        } else {
            h_flex()
                .w_full()
                .items_start()
                .gap(px(14.))
                .child(details_card)
                .child(
                    v_flex()
                        .w(px(292.))
                        .flex_shrink_0()
                        .gap(px(14.))
                        .child(connection_card)
                        .child(actions_card),
                )
                .into_any_element()
        };

        v_flex()
            .w_full()
            .gap(px(14.))
            .child(header)
            .child(hero)
            .child(cards)
    }

    pub(super) fn render_account_manager(
        &self,
        viewport_width: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let compact = viewport_width < 1000.;
        let narrow = viewport_width < 700.;
        let stack_rows = narrow;
        let signed_in = self.state.is_signed_in();
        let current_id = self.state.account.clone();
        let total = self.accounts.len();
        let signed_in_count = self
            .accounts
            .iter()
            .filter(|account| account.authenticated)
            .count();
        let signed_out_count = total.saturating_sub(signed_in_count);
        let header_icon = if narrow { 36. } else { 42. };
        let header_title = if narrow { 21. } else { 23. };

        let header = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap(px(if narrow { 8. } else { 12. }))
            .child(
                h_flex()
                    .flex_1()
                    .min_w(px(0.))
                    .gap(px(if narrow { 10. } else { 12. }))
                    .items_center()
                    .child(
                        div()
                            .size(px(header_icon))
                            .flex_shrink_0()
                            .rounded(px(if narrow { 11. } else { 13. }))
                            .bg(theme::accent_soft())
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                Icon::new(IconName::Users)
                                    .size(px(if narrow { 18. } else { 21. }))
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
                                    .truncate()
                                    .text_size(px(header_title))
                                    .font_weight(FontWeight::BOLD)
                                    .line_height(relative(1.25))
                                    .text_color(theme::text())
                                    .child(i18n::t("Account manager")),
                            )
                            .child(
                                div()
                                    .text_size(px(if narrow { 11.5 } else { 12.5 }))
                                    .line_height(relative(1.45))
                                    .text_color(theme::muted())
                                    .child(i18n::t("Add and manage the accounts on this device.")),
                            ),
                    ),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .gap(px(8.))
                    .when(!signed_in, |this| {
                        this.child(
                            Button::new("account-manager-back")
                                .label(i18n::t("Back to sign in"))
                                .icon(IconName::ChevronLeft)
                                .outline()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.set_active_view(RailView::Chats, cx);
                                })),
                        )
                    })
                    .child(
                        Button::new("account-manager-add")
                            .label(i18n::t("Add account"))
                            .icon(IconName::UserPlus)
                            .primary()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_add_account_dialog(window, cx)
                            })),
                    ),
            );

        let stat_padding = if narrow { 10. } else { 12. };
        let stat_label_size = if narrow { 10.5 } else { 11.5 };
        let stat_value_size = if narrow { 19. } else { 22. };
        let stat_icon_size = if narrow { 13. } else { 14. };
        let stat_gap = if narrow { 4. } else { 6. };
        let stat_tile = |icon: IconName, label: String, value: usize, tone: Hsla| -> Div {
            settings_card()
                .flex_1()
                .min_w(px(0.))
                .p(px(stat_padding))
                .gap(px(stat_gap))
                .child(
                    h_flex()
                        .gap(px(6.))
                        .items_center()
                        .child(Icon::new(icon).size(px(stat_icon_size)).text_color(tone))
                        .child(
                            div()
                                .truncate()
                                .text_size(px(stat_label_size))
                                .text_color(theme::muted())
                                .child(label),
                        ),
                )
                .child(
                    div()
                        .text_size(px(stat_value_size))
                        .font_weight(FontWeight::BOLD)
                        .line_height(relative(1.1))
                        .text_color(theme::text())
                        .child(value.to_string()),
                )
        };
        let stats = h_flex()
            .w_full()
            .gap(px(if narrow { 8. } else { 10. }))
            .child(stat_tile(
                IconName::Users,
                i18n::t("All accounts"),
                total,
                theme::accent(),
            ))
            .child(stat_tile(
                IconName::CircleCheck,
                i18n::t("Signed in"),
                signed_in_count,
                theme::success(),
            ))
            .child(stat_tile(
                IconName::CircleX,
                i18n::t("Signed out"),
                signed_out_count,
                theme::muted(),
            ));

        let rows: Vec<AnyElement> = self
            .accounts
            .iter()
            .map(|account| {
                let active = current_id.as_deref() == Some(account.id.as_str());
                let display = account_display_name(account);
                let username = account_own_username(account).map(str::to_owned);
                let has_alias = account
                    .alias
                    .as_deref()
                    .is_some_and(|alias| !alias.trim().is_empty());
                let connection =
                    connection_label(account.connection.as_deref(), account.authenticated);
                let tone = account_connection_tone(
                    account.connection.as_deref(),
                    account.authenticated,
                    account.offline_mode,
                    active && self.login_busy,
                );
                let subtitle = match username {
                    Some(username) => format!("@{username}"),
                    None if has_alias => i18n::t("No WeChat ID yet"),
                    None => i18n::t("No alias or WeChat ID yet"),
                };
                let account_id = account.id.clone();
                let can_remove = !active && !account.authenticated;
                let avatar_name = display.clone();
                let avatar_identity = account_own_username(account)
                    .map(|username| (account.id.clone(), username.to_owned()));
                let avatar = div()
                    .relative()
                    .flex_shrink_0()
                    .size(px(42.))
                    .child(self.render_avatar(avatar_identity.as_ref(), &avatar_name, 42., 16.))
                    .child(
                        div()
                            .absolute()
                            .right(px(-1.))
                            .bottom(px(-1.))
                            .size(px(12.))
                            .rounded_full()
                            .bg(tone)
                            .border_2()
                            .border_color(if active {
                                theme::accent_soft()
                            } else {
                                theme::panel_soft()
                            }),
                    );
                let info = v_flex()
                    .flex_1()
                    .min_w(px(0.))
                    .gap(px(3.))
                    .child(
                        h_flex()
                            .w_full()
                            .gap(px(6.))
                            .items_center()
                            .child(
                                div()
                                    .min_w(px(0.))
                                    .truncate()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme::text())
                                    .child(display),
                            )
                            .when(active, |this| {
                                this.child(
                                    div()
                                        .flex_shrink_0()
                                        .px(px(6.))
                                        .py(px(1.))
                                        .rounded_full()
                                        .bg(theme::accent())
                                        .text_size(px(9.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme::white())
                                        .child(i18n::t("Current")),
                                )
                            }),
                    )
                    .child(
                        div()
                            .w_full()
                            .truncate()
                            .text_size(px(11.5))
                            .text_color(theme::muted())
                            .child(subtitle),
                    );
                let pill = h_flex()
                    .flex_shrink_0()
                    .gap(px(6.))
                    .px(px(9.))
                    .py(px(4.))
                    .rounded_full()
                    .border_1()
                    .border_color(theme::border())
                    .bg(theme::panel_elevated())
                    .child(div().size(px(7.)).rounded_full().bg(tone))
                    .child(
                        div()
                            .text_size(px(11.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme::text_soft())
                            .child(connection),
                    );
                let primary_action: Option<AnyElement> = if active {
                    Some(
                        Button::new("manager-account-settings")
                            .label(i18n::t("Account settings"))
                            .icon(IconName::Settings)
                            .outline()
                            .small()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.open_account_settings(cx);
                            }))
                            .into_any_element(),
                    )
                } else if account.authenticated {
                    None
                } else {
                    Some(
                        Button::new(SharedString::from(format!(
                            "manager-account-sign-in-{}",
                            account.id
                        )))
                        .label(i18n::t("Sign in"))
                        .icon(IconName::LogIn)
                        .outline()
                        .small()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.switch_account(&account_id, cx);
                        }))
                        .into_any_element(),
                    )
                };
                let remove_action: Option<AnyElement> = can_remove.then(|| {
                    let remove_id = account.id.clone();
                    Button::new(SharedString::from(format!(
                        "manager-account-remove-{}",
                        account.id
                    )))
                    .icon(IconName::Trash)
                    .ghost()
                    .small()
                    .tooltip(i18n::t("Remove account"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_remove_account_dialog(&remove_id, cx);
                    }))
                    .into_any_element()
                });
                let row = div()
                    .id(SharedString::from(format!(
                        "manager-account-row-{}",
                        account.id
                    )))
                    .w_full()
                    .flex()
                    .when(stack_rows, |this| this.flex_col().gap(px(10.)))
                    .when(!stack_rows, |this| {
                        this.flex_row().items_center().gap(px(12.))
                    })
                    .p(px(12.))
                    .rounded(px(14.))
                    .border_1()
                    .when(active, |this| {
                        this.bg(theme::accent_soft())
                            .border_color(theme::accent_alpha(0.26))
                    })
                    .when(!active, |this| {
                        this.bg(theme::panel_soft()).border_color(theme::border())
                    });
                if stack_rows {
                    row.child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .gap(px(10.))
                            .child(avatar)
                            .child(info)
                            .when_some(remove_action, |this, remove_action| {
                                this.child(
                                    h_flex()
                                        .id(SharedString::from(format!(
                                            "manager-account-remove-wrap-{}",
                                            account.id
                                        )))
                                        .flex_shrink_0()
                                        .on_click(|_, _, cx| cx.stop_propagation())
                                        .child(remove_action),
                                )
                            }),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .gap(px(8.))
                            .pl(px(52.))
                            .child(pill)
                            .child(div().flex_1())
                            .when_some(primary_action, |this, primary_action| {
                                this.child(
                                    h_flex()
                                        .id(SharedString::from(format!(
                                            "manager-account-primary-wrap-{}",
                                            account.id
                                        )))
                                        .flex_shrink_0()
                                        .on_click(|_, _, cx| cx.stop_propagation())
                                        .child(primary_action),
                                )
                            }),
                    )
                    .into_any_element()
                } else {
                    row.child(avatar)
                        .child(info)
                        .child(
                            h_flex()
                                .id(SharedString::from(format!(
                                    "manager-account-actions-{}",
                                    account.id
                                )))
                                .flex_shrink_0()
                                .items_center()
                                .gap(px(8.))
                                .on_click(|_, _, cx| cx.stop_propagation())
                                .child(pill)
                                .when_some(primary_action, |this, primary_action| {
                                    this.child(primary_action)
                                })
                                .when_some(remove_action, |this, remove_action| {
                                    this.child(remove_action)
                                }),
                        )
                        .into_any_element()
                }
            })
            .collect();

        let list_card = settings_card()
            .w_full()
            .gap(px(10.))
            .p(px(if narrow { 12. } else { 16. }))
            .child(
                h_flex()
                    .w_full()
                    .justify_between()
                    .items_center()
                    .gap(px(10.))
                    .child(settings_section_header(
                        IconName::Users,
                        i18n::t("All accounts"),
                    )),
            )
            .when(rows.is_empty(), |this| {
                this.child(
                    v_flex()
                        .w_full()
                        .items_center()
                        .gap(px(10.))
                        .py(px(44.))
                        .child(
                            div()
                                .size(px(52.))
                                .rounded(px(16.))
                                .bg(theme::accent_soft())
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    Icon::new(IconName::Users)
                                        .size(px(24.))
                                        .text_color(theme::accent()),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(14.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme::text())
                                .child(i18n::t("No accounts yet")),
                        )
                        .child(
                            div()
                                .max_w(px(320.))
                                .text_center()
                                .text_size(px(12.))
                                .line_height(relative(1.6))
                                .text_color(theme::muted())
                                .child(i18n::t(
                                    "Create a new account slot and scan with WeChat to sign in.",
                                )),
                        ),
                )
            })
            .children(rows);

        v_flex()
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .bg(theme::background())
            .child(
                v_flex()
                    .id("account-manager-body")
                    .flex_1()
                    .min_h(px(0.))
                    .w_full()
                    .overflow_y_scrollbar()
                    .items_center()
                    .child(
                        v_flex()
                            .w_full()
                            .max_w(px(840.))
                            .px(px(if narrow {
                                14.
                            } else if compact {
                                20.
                            } else {
                                26.
                            }))
                            .py(px(if narrow {
                                14.
                            } else if compact {
                                18.
                            } else {
                                22.
                            }))
                            .gap(px(if narrow { 10. } else { 14. }))
                            .child(header)
                            .child(stats)
                            .child(list_card),
                    ),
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
                i18n::t("No media cache needed clearing")
            } else {
                trf!(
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
                    .child(Label::new(i18n::t("Media & cache"))),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(colors.muted_foreground)
                    .child(Label::new(trf!("Auto-download ceiling: {} bytes ({})", max_bytes, format_bytes(max_bytes)))),
            )
            .child(
                h_flex().gap_2().child(
                    Button::new("settings-reload")
                        .label(if self.settings_loading {
                            i18n::t("Loading…")
                        } else {
                            i18n::t("Reload settings")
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
                        .text_color(theme::danger_text())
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
                    .child(div().text_sm().child(Label::new(i18n::t("Proactive cache"))))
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
                                    .child(Label::new(i18n::t(label)))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(colors.muted_foreground)
                                            .child(Label::new(i18n::t(hint))),
                                    ),
                            )
                            .child(
                                Button::new(SharedString::from(format!("cache-toggle-{key}")))
                                    .label(if saving {
                                        i18n::t("Saving…")
                                    } else if on {
                                        i18n::t("On")
                                    } else {
                                        i18n::t("Off")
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
                    .child(div().text_sm().child(Label::new(i18n::t("Clear media cache"))))
                    .child(
                        div()
                            .text_xs()
                            .text_color(colors.muted_foreground)
                            .child(Label::new(
                                i18n::t("Only derived cache files are removed; chats and received messages stay."),
                            )),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .flex_wrap()
                            .children(CACHE_AGES.into_iter().map(|(label, seconds)| {
                                let label = i18n::t(label);
                                h_flex().child(
                                    Button::new(SharedString::from(format!(
                                        "cache-purge-{}",
                                        seconds
                                            .map(|value| value.to_string())
                                            .unwrap_or_else(|| "all".into())
                                    )))
                                    .label(label.clone())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.request_purge(seconds, label.as_str(), cx)
                                    })),
                                )
                            })),
                    )
                    .when(self.cache_purging, |this| {
                        this.child(
                            div()
                                .text_sm()
                                .text_color(colors.muted_foreground)
                                .child(Label::new(i18n::t("Clearing cache…"))),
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
                        .border_color(theme::warning())
                        .child(
                            div()
                                .text_sm()
                                .child(Label::new(trf!("Clear cache older than {}? Only cache files are deleted; chats and media metadata stay.", confirm.label))),
                        )
                        .child(
                            h_flex()
                                .gap_2()
                                .child(
                                    Button::new("purge-cancel")
                                        .label(i18n::t("Cancel"))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.cancel_purge(cx)
                                        })),
                                )
                                .child(
                                    Button::new("purge-confirm")
                                        .label(i18n::t("Clear"))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.confirm_purge(cx)
                                        })),
                                ),
                        ),
                )
            })
    }
}
