#![cfg_attr(not(feature = "chat-slice"), allow(dead_code))]
//! Desktop UI translation (Chinese / English).
//!
//! Source strings in the GPUI desktop are written in English and passed to
//! [`t`] (or the [`trf!`] macro for formatted templates). The Chinese catalogue
//! in `i18n/zh.json` maps those English sources to Chinese; English needs no
//! catalogue and returns the source text unchanged. An unknown source string
//! falls back to itself, so a missing translation degrades to English.
//!
//! The chosen locale is detected from the system language on first launch and
//! saved under the local app data directory, separate from the official
//! profile.

use std::{
    collections::HashMap,
    fmt::Display,
    path::{Path, PathBuf},
    sync::{OnceLock, RwLock},
};

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Locale {
    Zh,
    En,
}

impl Locale {
    pub const ALL: [Locale; 2] = [Locale::Zh, Locale::En];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Zh => "zh",
            Self::En => "en",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Zh => "中文",
            Self::En => "English",
        }
    }

    fn from_tag(tag: &str) -> Option<Self> {
        let tag = tag.trim().to_lowercase();
        if tag.starts_with("zh") {
            Some(Self::Zh)
        } else if tag.starts_with("en") {
            Some(Self::En)
        } else {
            None
        }
    }
}

static LOCALE: RwLock<Option<Locale>> = RwLock::new(None);

fn catalog() -> &'static HashMap<String, String> {
    static CATALOG: OnceLock<HashMap<String, String>> = OnceLock::new();
    CATALOG
        .get_or_init(|| serde_json::from_str(include_str!("../i18n/zh.json")).unwrap_or_default())
}

fn detect_system_locale() -> Locale {
    for tag in sys_locale::get_locales() {
        if let Some(locale) = Locale::from_tag(&tag) {
            return locale;
        }
    }
    Locale::En
}

#[derive(Default, Serialize, Deserialize)]
struct LocalePrefs {
    #[serde(default)]
    locale: Option<String>,
}

fn prefs_path() -> Option<PathBuf> {
    let base = dirs::data_local_dir()?.join("io.github.thisnick.agent-wechat");
    Some(base.join("gpui-locale.json"))
}

fn load_from(path: &Path) -> Option<Locale> {
    let bytes = std::fs::read(path).ok()?;
    let prefs: LocalePrefs = serde_json::from_slice(&bytes).ok()?;
    prefs.locale.as_deref().and_then(Locale::from_tag)
}

fn load_persisted() -> Option<Locale> {
    load_from(&prefs_path()?)
}

fn persist_to(path: &Path, locale: Locale) {
    let prefs = LocalePrefs {
        locale: Some(locale.as_str().to_owned()),
    };
    if let Ok(bytes) = serde_json::to_vec_pretty(&prefs) {
        crate::ui_settings::write_atomic(path, &bytes);
    }
}

fn persist(locale: Locale) {
    let Some(path) = prefs_path() else {
        return;
    };
    persist_to(&path, locale);
}

/// Loads the saved language, or detects the system language on first launch.
/// Safe to call before the GPUI application starts.
pub fn init() {
    let locale = load_persisted().unwrap_or_else(detect_system_locale);
    if let Ok(mut current) = LOCALE.write() {
        *current = Some(locale);
    }
}

pub fn locale() -> Locale {
    if let Ok(current) = LOCALE.read()
        && let Some(locale) = *current
    {
        return locale;
    }
    let detected = load_persisted().unwrap_or_else(detect_system_locale);
    if let Ok(mut current) = LOCALE.write() {
        *current = Some(detected);
    }
    detected
}

/// Switches the interface language and saves the choice on this device.
pub fn set_locale(locale: Locale) {
    if let Ok(mut current) = LOCALE.write() {
        *current = Some(locale);
    }
    persist(locale);
}

fn translate(locale: Locale, source: &str) -> String {
    match locale {
        Locale::En => source.to_owned(),
        Locale::Zh => catalog()
            .get(source)
            .cloned()
            .unwrap_or_else(|| source.to_owned()),
    }
}

/// Translates an English source string into the current language. A string
/// that is already translated (or unknown) is returned unchanged.
pub fn t(text: impl AsRef<str>) -> String {
    translate(locale(), text.as_ref())
}

fn tf_for(locale: Locale, template: &str, args: &[&dyn Display]) -> String {
    let translated = translate(locale, template);
    let mut out = String::with_capacity(translated.len() + 16);
    let mut parts = translated.split("{}");
    if let Some(first) = parts.next() {
        out.push_str(first);
    }
    for (index, part) in parts.enumerate() {
        if let Some(value) = args.get(index) {
            out.push_str(&value.to_string());
        }
        out.push_str(part);
    }
    out
}

/// Translates a `{}` template and fills its placeholders from the arguments.
pub fn tf(template: &str, args: &[&dyn Display]) -> String {
    tf_for(locale(), template, args)
}

/// Translates a formatted template: `trf!("Hello {}", name)`.
#[macro_export]
macro_rules! trf {
    ($template:expr $(,)?) => {
        $crate::i18n::t($template)
    };
    ($template:expr, $($arg:expr),+ $(,)?) => {{
        $crate::i18n::tf(
            $template,
            &[$(&($arg) as &dyn ::std::fmt::Display),+],
        )
    }};
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn placeholders(text: &str) -> HashSet<&str> {
        let mut out = HashSet::new();
        let mut rest = text;
        while let Some(index) = rest.find('{') {
            if rest[index..].starts_with("{{") {
                rest = &rest[index + 2..];
                continue;
            }
            let after = &rest[index + 1..];
            if let Some(end) = after.find('}') {
                out.insert(&after[..end]);
                rest = &after[end + 1..];
            } else {
                break;
            }
        }
        out
    }

    #[test]
    fn chinese_catalog_translates_and_placeholders_match() {
        let catalog = catalog();
        assert!(!catalog.is_empty(), "expected zh translations");
        for (source, translation) in catalog {
            assert!(!source.trim().is_empty(), "empty source key");
            assert!(
                !translation.trim().is_empty(),
                "empty translation for {source:?}"
            );
            let source_placeholders = placeholders(source);
            let translated_placeholders = placeholders(translation);
            assert_eq!(
                source_placeholders.len(),
                translated_placeholders.len(),
                "placeholder count mismatch for {source:?} -> {translation:?}"
            );
            assert!(
                translated_placeholders
                    .iter()
                    .all(|name| source_placeholders.contains(name)),
                "placeholder names mismatch for {source:?} -> {translation:?}"
            );
        }
    }

    #[test]
    fn lookup_falls_back_to_source_and_maps_chinese() {
        assert_eq!(translate(Locale::En, "Settings"), "Settings");
        assert_eq!(translate(Locale::Zh, "Settings"), "设置");
        assert_eq!(
            translate(Locale::Zh, "Unknown source string"),
            "Unknown source string"
        );
        assert_eq!(
            tf_for(
                Locale::Zh,
                "Account {} refreshed ({})",
                &[&"demo", &"online"]
            ),
            "账号 demo 已刷新（online）"
        );
    }

    #[test]
    fn saved_locale_round_trips_through_a_file() {
        let dir = std::env::temp_dir().join(format!("agent-wechat-locale-{}", std::process::id()));
        let path = dir.join("gpui-locale.json");
        let _ = std::fs::remove_dir_all(&dir);

        persist_to(&path, Locale::Zh);
        assert_eq!(load_from(&path), Some(Locale::Zh));
        persist_to(&path, Locale::En);
        assert_eq!(load_from(&path), Some(Locale::En));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn locale_tags_parse() {
        assert_eq!(Locale::from_tag("zh-CN"), Some(Locale::Zh));
        assert_eq!(Locale::from_tag("en-US"), Some(Locale::En));
        assert_eq!(Locale::from_tag("fr"), None);
    }
}
