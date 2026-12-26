#![cfg_attr(not(feature = "chat-slice"), allow(dead_code))]
//! Local appearance, bubble style and notification preferences.
//!
//! These mirror the browser frontend's `vane.wechat.ui-settings` document and
//! the desktop notification switches. They affect only this device's desktop
//! window and are stored under the local app data directory, separate from the
//! official WeChat profile.

use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};

pub const THEME_BLUE: &str = "blue";
pub const THEME_GREEN: &str = "green";
pub const THEME_PURPLE: &str = "purple";
pub const THEME_ORANGE: &str = "orange";
pub const THEME_ROSE: &str = "rose";

pub const DEFAULT_THEME_ID: &str = THEME_GREEN;
pub const DEFAULT_BUBBLE_FONT_SIZE: f32 = 18.0;
const BUBBLE_STYLE_VERSION: u32 = 1;
const LEGACY_DEFAULT_BUBBLE_FONT_SIZE: f64 = 13.5;
pub const DEFAULT_TRANSLATE_TARGET: &str = "en";
pub const DEFAULT_TOAST_DURATION_MS: u64 = 4200;
#[allow(dead_code)]
pub const TOAST_LIMIT: usize = 3;
#[allow(dead_code)]
pub const TOAST_RECENT_WINDOW_MS: i64 = 10 * 60 * 1000;
#[allow(dead_code)]
pub const NOTIFICATION_SOUND_MIN_INTERVAL_MS: i64 = 3000;
pub const MIN_BUBBLE_FONT_SIZE: f32 = 12.0;
pub const MAX_BUBBLE_FONT_SIZE: f32 = 18.0;
/// Bounds of the user-dragged chat list column. The layout also clamps the
/// column against the window so the chat pane keeps a usable width.
pub const MIN_THREAD_LIST_WIDTH: f32 = 200.0;
pub const MAX_THREAD_LIST_WIDTH: f32 = 420.0;
pub const MIN_TOAST_DURATION_MS: u64 = 2000;
pub const MAX_TOAST_DURATION_MS: u64 = 30_000;

/// The languages WeChat's own translation accepts, with their English display
/// labels (translated through the UI catalogue).
pub const TRANSLATION_LANGUAGES: [(&str, &str); 18] = [
    ("zh_CN", "Chinese (Simplified)"),
    ("zh_TW", "Chinese (Traditional, Taiwan)"),
    ("zh_HK", "Chinese (Traditional, Hong Kong)"),
    ("en", "English"),
    ("ja", "Japanese"),
    ("ko", "Korean"),
    ("fr", "French"),
    ("de", "German"),
    ("es", "Spanish"),
    ("it", "Italian"),
    ("pt", "Portuguese"),
    ("ru", "Russian"),
    ("ar", "Arabic"),
    ("th", "Thai"),
    ("vi", "Vietnamese"),
    ("id", "Indonesian"),
    ("ms", "Malay"),
    ("tr", "Turkish"),
];

/// Whether `code` is one of the languages WeChat's translation accepts.
pub fn is_translation_language(code: &str) -> bool {
    TRANSLATION_LANGUAGES
        .iter()
        .any(|(value, _)| *value == code)
}

/// The English label of a language code, or the code itself when unknown.
pub fn translation_language_label(code: &str) -> &str {
    TRANSLATION_LANGUAGES
        .iter()
        .find(|(value, _)| *value == code)
        .map(|(_, label)| *label)
        .unwrap_or(code)
}

/// One interface accent theme, matching the web `UI_THEMES` list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UiTheme {
    pub id: &'static str,
    /// English source label translated at render time.
    pub label: &'static str,
    pub accent: u32,
    pub accent_strong: u32,
    /// Start and end colors of the outgoing bubble gradient.
    pub bubble_start: u32,
    pub bubble_end: u32,
}

pub const UI_THEMES: [UiTheme; 5] = [
    UiTheme {
        id: THEME_BLUE,
        label: "Default blue",
        accent: 0x2f7cf6,
        accent_strong: 0x1f6feb,
        bubble_start: 0x2f7cf6,
        bubble_end: 0x245fdc,
    },
    UiTheme {
        id: THEME_GREEN,
        label: "WeChat green",
        accent: 0x07c160,
        accent_strong: 0x06ad56,
        bubble_start: 0x07c160,
        bubble_end: 0x06a451,
    },
    UiTheme {
        id: THEME_PURPLE,
        label: "Violet",
        accent: 0x8b5cf6,
        accent_strong: 0x6d28d9,
        bubble_start: 0x8b5cf6,
        bubble_end: 0x6d28d9,
    },
    UiTheme {
        id: THEME_ORANGE,
        label: "Warm orange",
        accent: 0xf97316,
        accent_strong: 0xea580c,
        bubble_start: 0xf97316,
        bubble_end: 0xea580c,
    },
    UiTheme {
        id: THEME_ROSE,
        label: "Rose",
        accent: 0xf43f5e,
        accent_strong: 0xe11d48,
        bubble_start: 0xf43f5e,
        bubble_end: 0xe11d48,
    },
];

pub const INCOMING_PRESETS: [u32; 6] = [0xeef1f6, 0xffffff, 0xe8f1ff, 0xe9f7ef, 0xf1ecff, 0x1a212c];
pub const OUTGOING_PRESETS: [u32; 5] = [0x2f7cf6, 0x07c160, 0x8b5cf6, 0xf97316, 0xf43f5e];

pub fn theme_by_id(id: &str) -> UiTheme {
    UI_THEMES
        .iter()
        .copied()
        .find(|theme| theme.id == id)
        .unwrap_or(UI_THEMES[0])
}

#[derive(Clone, Debug, PartialEq)]
pub struct UiSettings {
    pub theme_id: String,
    pub theme_mode: String,
    pub bubble_font_size: f32,
    /// Empty means "follow the theme"; otherwise `#rrggbb`.
    pub bubble_in_color: String,
    /// Empty means "follow the accent theme"; otherwise `#rrggbb`.
    pub bubble_out_color: String,
    pub toast_enabled: bool,
    pub toast_duration_ms: u64,
    pub notifications_enabled: bool,
    pub notification_sound_enabled: bool,
    /// Language WeChat translates messages to: one of `TRANSLATION_LANGUAGES`.
    pub translate_target: String,
    /// Width the user dragged the chat list column to, in logical pixels.
    /// `None` keeps the responsive default width for the window size.
    pub thread_list_width: Option<f32>,
    /// Accounts whose desktop notifications are switched off on this device.
    pub notification_disabled_accounts: Vec<String>,
}

impl Default for UiSettings {
    fn default() -> Self {
        Self {
            theme_id: DEFAULT_THEME_ID.to_owned(),
            theme_mode: "dark".to_owned(),
            bubble_font_size: DEFAULT_BUBBLE_FONT_SIZE,
            bubble_in_color: String::new(),
            bubble_out_color: String::new(),
            toast_enabled: true,
            toast_duration_ms: DEFAULT_TOAST_DURATION_MS,
            notifications_enabled: true,
            notification_sound_enabled: true,
            translate_target: DEFAULT_TRANSLATE_TARGET.to_owned(),
            thread_list_width: None,
            notification_disabled_accounts: Vec::new(),
        }
    }
}

impl UiSettings {
    pub fn is_light(&self) -> bool {
        self.theme_mode == "light"
    }

    pub fn theme(&self) -> UiTheme {
        theme_by_id(&self.theme_id)
    }

    pub fn bubble_in_rgb(&self) -> Option<u32> {
        parse_hex_color(&self.bubble_in_color)
    }

    pub fn bubble_out_rgb(&self) -> Option<u32> {
        parse_hex_color(&self.bubble_out_color)
    }

    /// Whether desktop notifications are enabled for this account.
    #[allow(dead_code)]
    pub fn notifications_for(&self, account: Option<&str>) -> bool {
        if !self.notifications_enabled {
            return false;
        }
        account.is_none_or(|account| {
            !self
                .notification_disabled_accounts
                .iter()
                .any(|item| item == account)
        })
    }

    #[allow(dead_code)]
    pub fn set_account_notifications(&mut self, account: &str, enabled: bool) {
        self.notification_disabled_accounts
            .retain(|item| item != account);
        if !enabled {
            self.notification_disabled_accounts.push(account.to_owned());
        }
    }

    /// Parses a stored document with the browser frontend's tolerance for
    /// missing, mistyped or out-of-range fields.
    pub fn from_json(root: &Value) -> Self {
        let mut settings = Self::default();
        if let Some(value) = root.get("themeId").and_then(Value::as_str)
            && UI_THEMES.iter().any(|theme| theme.id == value)
        {
            settings.theme_id = value.to_owned();
        }
        if let Some(value) = root.get("bubbleFontSize").and_then(Value::as_f64)
            && value.is_finite()
        {
            settings.bubble_font_size = if root.get("bubbleStyleVersion").is_none()
                && value == LEGACY_DEFAULT_BUBBLE_FONT_SIZE
            {
                DEFAULT_BUBBLE_FONT_SIZE
            } else {
                (value as f32).clamp(MIN_BUBBLE_FONT_SIZE, MAX_BUBBLE_FONT_SIZE)
            };
        }
        if root.get("themeMode").and_then(Value::as_str) == Some("light") {
            settings.theme_mode = "light".to_owned();
        }
        if let Some(value) = root.get("bubbleInColor").and_then(Value::as_str) {
            settings.bubble_in_color = normalize_hex_color(value);
        }
        if let Some(value) = root.get("bubbleOutColor").and_then(Value::as_str) {
            settings.bubble_out_color = normalize_hex_color(value);
        }
        if let Some(value) = root.get("toastDurationMs").and_then(Value::as_f64)
            && value.is_finite()
        {
            settings.toast_duration_ms =
                (value.round() as u64).clamp(MIN_TOAST_DURATION_MS, MAX_TOAST_DURATION_MS);
        }
        settings.toast_enabled = root.get("toastEnabled").and_then(Value::as_bool) != Some(false);
        settings.notifications_enabled =
            root.get("notificationsEnabled").and_then(Value::as_bool) != Some(false);
        settings.notification_sound_enabled = root
            .get("notificationSoundEnabled")
            .and_then(Value::as_bool)
            != Some(false);
        if let Some(value) = root.get("translateTarget").and_then(Value::as_str)
            && is_translation_language(value)
        {
            settings.translate_target = value.to_owned();
        }
        if let Some(value) = root
            .get("threadListWidth")
            .and_then(Value::as_f64)
            .filter(|value| value.is_finite())
        {
            settings.thread_list_width =
                Some((value as f32).clamp(MIN_THREAD_LIST_WIDTH, MAX_THREAD_LIST_WIDTH));
        }
        if let Some(items) = root
            .get("notificationDisabledAccounts")
            .and_then(Value::as_array)
        {
            settings.notification_disabled_accounts = items
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|item| !item.is_empty())
                .take(64)
                .map(str::to_owned)
                .collect();
        }
        settings
    }

    pub fn to_json(&self) -> Value {
        json!({
            "themeId": self.theme_id,
            "bubbleFontSize": self.bubble_font_size,
            "bubbleStyleVersion": BUBBLE_STYLE_VERSION,
            "themeMode": self.theme_mode,
            "bubbleInColor": self.bubble_in_color,
            "bubbleOutColor": self.bubble_out_color,
            "toastDurationMs": self.toast_duration_ms,
            "toastEnabled": self.toast_enabled,
            "notificationsEnabled": self.notifications_enabled,
            "notificationSoundEnabled": self.notification_sound_enabled,
            "translateTarget": self.translate_target,
            "threadListWidth": self.thread_list_width,
            "notificationDisabledAccounts": self.notification_disabled_accounts,
        })
    }
}

fn settings_path() -> Option<PathBuf> {
    let base = dirs::data_local_dir()?.join("io.github.thisnick.agent-wechat");
    Some(base.join("gpui-ui-settings.json"))
}

pub fn load() -> UiSettings {
    let Some(path) = settings_path() else {
        return UiSettings::default();
    };
    load_from(&path)
}

fn load_from(path: &Path) -> UiSettings {
    let Ok(bytes) = fs::read(path) else {
        return UiSettings::default();
    };
    let Ok(root) = serde_json::from_slice::<Value>(&bytes) else {
        return UiSettings::default();
    };
    UiSettings::from_json(&root)
}

pub fn save(settings: &UiSettings) {
    let Some(path) = settings_path() else {
        return;
    };
    save_to(&path, settings);
}

fn save_to(path: &Path, settings: &UiSettings) {
    if let Ok(bytes) = serde_json::to_vec_pretty(&settings.to_json()) {
        write_atomic(path, &bytes);
    }
}

/// Replaces `path` with `bytes` through a sibling temporary file so an
/// interrupted save cannot leave a truncated preferences document behind.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let temp = path.with_file_name(format!(
        ".{}.{}.tmp",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("prefs"),
        std::process::id()
    ));
    if fs::write(&temp, bytes).is_ok() && fs::rename(&temp, path).is_ok() {
        return;
    }
    let _ = fs::remove_file(&temp);
    let _ = fs::write(path, bytes);
}

/// Normalizes a `#rrggbb` color to lowercase; anything else becomes empty.
pub fn normalize_hex_color(value: &str) -> String {
    let trimmed = value.trim();
    let Some(hex) = trimmed.strip_prefix('#') else {
        return String::new();
    };
    if hex.len() == 6 && hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        format!("#{}", hex.to_ascii_lowercase())
    } else {
        String::new()
    }
}

/// Parses a normalized `#rrggbb` color into `0xRRGGBB`.
pub fn parse_hex_color(value: &str) -> Option<u32> {
    let normalized = normalize_hex_color(value);
    let hex = normalized.strip_prefix('#')?;
    u32::from_str_radix(hex, 16).ok()
}

pub fn hex_string(rgb: u32) -> String {
    format!("#{:06x}", rgb & 0x00ff_ffff)
}

/// Mixes two `0xRRGGBB` colors by `ratio` (0 = base, 1 = target).
pub fn mix_hex(base: u32, target: u32, ratio: f32) -> u32 {
    let mix = |shift: u32| {
        let from = ((base >> shift) & 0xff) as f32;
        let to = ((target >> shift) & 0xff) as f32;
        (from + (to - from) * ratio).round().clamp(0., 255.) as u32
    };
    (mix(16) << 16) | (mix(8) << 8) | mix(0)
}

fn channel_luminance(value: u32) -> f32 {
    let unit = value as f32 / 255.;
    if unit <= 0.03928 {
        unit / 12.92
    } else {
        ((unit + 0.055) / 1.055).powf(2.4)
    }
}

/// WCAG relative luminance of an `0xRRGGBB` color.
pub fn relative_luminance(rgb: u32) -> f32 {
    0.2126 * channel_luminance((rgb >> 16) & 0xff)
        + 0.7152 * channel_luminance((rgb >> 8) & 0xff)
        + 0.0722 * channel_luminance(rgb & 0xff)
}

/// Picks dark or white text for a bubble fill, matching the web UI.
pub fn readable_text_color(rgb: u32) -> u32 {
    if relative_luminance(rgb) > 0.35 {
        0x0f172a
    } else {
        0xffffff
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_use_the_wechat_green_dark_theme() {
        let settings = UiSettings::default();
        assert_eq!(settings.theme_id, "green");
        assert_eq!(settings.bubble_font_size, 18.0);
        assert_eq!(settings.theme_mode, "dark");
        assert_eq!(settings.toast_duration_ms, 4200);
        assert!(settings.toast_enabled);
        assert!(settings.notifications_enabled);
        assert!(settings.notification_sound_enabled);
    }

    #[test]
    fn parses_partial_and_mistyped_documents_gracefully() {
        let settings = UiSettings::from_json(&json!({
            "themeId": "nope",
            "themeMode": "LIGHT",
            "bubbleFontSize": "15",
            "toastDurationMs": "4200",
            "toastEnabled": 0,
        }));
        assert_eq!(settings.theme_id, "green");
        assert_eq!(settings.theme_mode, "dark");
        assert_eq!(settings.bubble_font_size, DEFAULT_BUBBLE_FONT_SIZE);
        assert_eq!(settings.toast_duration_ms, DEFAULT_TOAST_DURATION_MS);
        assert!(settings.toast_enabled);
    }

    #[test]
    fn restores_valid_values_and_clamps_ranges() {
        let settings = UiSettings::from_json(&json!({
            "themeId": "rose",
            "themeMode": "light",
            "bubbleFontSize": 30,
            "bubbleInColor": " #AABBCC ",
            "bubbleOutColor": "red",
            "toastDurationMs": 60_000,
            "toastEnabled": false,
            "notificationsEnabled": false,
            "notificationSoundEnabled": false,
            "notificationDisabledAccounts": ["demo", " ", 7],
        }));
        assert_eq!(settings.theme_id, "rose");
        assert!(settings.is_light());
        assert_eq!(settings.bubble_font_size, 18.0);
        assert_eq!(settings.bubble_in_color, "#aabbcc");
        assert_eq!(settings.bubble_out_color, "");
        assert_eq!(settings.toast_duration_ms, 30_000);
        assert!(!settings.toast_enabled);
        assert!(!settings.notifications_enabled);
        assert!(!settings.notification_sound_enabled);
        assert_eq!(settings.notification_disabled_accounts, vec!["demo"]);

        let low = UiSettings::from_json(&json!({ "bubbleFontSize": 11, "toastDurationMs": 500 }));
        assert_eq!(low.bubble_font_size, 12.0);
        assert_eq!(low.toast_duration_ms, 2_000);
    }

    #[test]
    fn migrates_legacy_default_bubble_size_but_preserves_versioned_values() {
        let legacy = UiSettings::from_json(&json!({ "bubbleFontSize": 13.5 }));
        assert_eq!(legacy.bubble_font_size, DEFAULT_BUBBLE_FONT_SIZE);
        assert_eq!(legacy.to_json()["bubbleStyleVersion"], BUBBLE_STYLE_VERSION);

        let custom = UiSettings::from_json(&json!({
            "bubbleStyleVersion": BUBBLE_STYLE_VERSION,
            "bubbleFontSize": 13.5,
        }));
        assert_eq!(custom.bubble_font_size, 13.5);
        assert_eq!(
            UiSettings::from_json(&custom.to_json()).bubble_font_size,
            13.5
        );
    }

    #[test]
    fn round_trips_through_json_and_files() {
        let settings = UiSettings::from_json(&json!({
            "themeId": "green",
            "themeMode": "light",
            "bubbleFontSize": 15.5,
            "bubbleOutColor": "#001122",
            "toastDurationMs": 5000,
            "toastEnabled": false,
        }));
        let json = settings.to_json();
        assert_eq!(UiSettings::from_json(&json), settings);

        let dir =
            std::env::temp_dir().join(format!("agent-wechat-ui-settings-{}", std::process::id()));
        let path = dir.join("ui.json");
        save_to(&path, &settings);
        assert_eq!(load_from(&path), settings);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_replaces_an_existing_file_without_leaving_temporary_files() {
        let dir = std::env::temp_dir().join(format!(
            "agent-wechat-ui-settings-atomic-{}",
            std::process::id()
        ));
        let path = dir.join("gpui-ui-settings.json");
        let _ = fs::remove_dir_all(&dir);
        save_to(&path, &UiSettings::default());

        let updated = UiSettings {
            theme_mode: "light".to_owned(),
            bubble_font_size: 15.0,
            ..UiSettings::default()
        };
        save_to(&path, &updated);
        assert_eq!(load_from(&path), updated);

        let names: Vec<String> = fs::read_dir(&dir)
            .expect("settings directory")
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["gpui-ui-settings.json".to_owned()]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn account_notification_switch_is_per_account() {
        let mut settings = UiSettings::default();
        assert!(settings.notifications_for(Some("demo")));
        settings.set_account_notifications("demo", false);
        assert!(!settings.notifications_for(Some("demo")));
        assert!(settings.notifications_for(Some("other")));
        settings.set_account_notifications("demo", true);
        assert!(settings.notifications_for(Some("demo")));
        settings.notifications_enabled = false;
        assert!(!settings.notifications_for(Some("other")));
    }

    #[test]
    fn translation_target_accepts_only_wechat_languages_and_survives_a_reload() {
        assert_eq!(TRANSLATION_LANGUAGES.len(), 18);
        for &(code, _) in &TRANSLATION_LANGUAGES {
            assert!(is_translation_language(code), "{code}");
        }
        assert!(!is_translation_language(""));
        assert!(!is_translation_language("xx"));
        assert_eq!(translation_language_label("ja"), "Japanese");
        assert_eq!(translation_language_label("xx"), "xx");

        let settings = UiSettings::from_json(&json!({ "translateTarget": "ja" }));
        assert_eq!(settings.translate_target, "ja");
        assert_eq!(
            UiSettings::from_json(&settings.to_json()).translate_target,
            "ja"
        );
        let invalid = UiSettings::from_json(&json!({ "translateTarget": "xx" }));
        assert_eq!(invalid.translate_target, DEFAULT_TRANSLATE_TARGET);
    }

    #[test]
    fn thread_list_width_is_optional_bounded_and_survives_a_reload() {
        let defaults = UiSettings::default();
        assert_eq!(defaults.thread_list_width, None);
        assert_eq!(UiSettings::from_json(&json!({})).thread_list_width, None);
        assert_eq!(
            UiSettings::from_json(&json!({ "threadListWidth": 333 })).thread_list_width,
            Some(333.0)
        );
        assert_eq!(
            UiSettings::from_json(&json!({ "threadListWidth": 50 })).thread_list_width,
            Some(MIN_THREAD_LIST_WIDTH)
        );
        assert_eq!(
            UiSettings::from_json(&json!({ "threadListWidth": 9999 })).thread_list_width,
            Some(MAX_THREAD_LIST_WIDTH)
        );
        assert_eq!(
            UiSettings::from_json(&json!({ "threadListWidth": "320" })).thread_list_width,
            None
        );
        let settings = UiSettings::from_json(&json!({ "threadListWidth": 272 }));
        assert_eq!(
            UiSettings::from_json(&settings.to_json()).thread_list_width,
            Some(272.0)
        );
    }

    #[test]
    fn color_helpers_match_the_web_math() {
        assert_eq!(normalize_hex_color(" #AABBCC "), "#aabbcc");
        assert_eq!(normalize_hex_color("aabbcc"), "");
        assert_eq!(normalize_hex_color("#abc"), "");
        assert_eq!(normalize_hex_color("#aabbcg"), "");
        assert_eq!(parse_hex_color("#2f7cf6"), Some(0x2f7cf6));
        assert_eq!(hex_string(0x2f7cf6), "#2f7cf6");
        assert_eq!(hex_string(0x1), "#000001");
        assert_eq!(mix_hex(0x000000, 0xffffff, 0.5), 0x808080);
        assert_eq!(mix_hex(0x2f7cf6, 0x000000, 0.12), 0x296dd8);
        assert_eq!(readable_text_color(0xffffff), 0x0f172a);
        assert_eq!(readable_text_color(0x000000), 0xffffff);
        assert_eq!(readable_text_color(0x2f7cf6), 0xffffff);
        assert_eq!(readable_text_color(0x07c160), 0x0f172a);
    }
}
