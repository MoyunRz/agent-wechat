//! Automatic-takeover rules: the PRD rule matrix (A1–A12, B1–B8, C1–C9,
//! D8–D10), its document shape, persistence and semantics.
//!
//! Stored document (`rules.json`, mirrors the frontend `wx-support-rules-*`):
//! `{ version: 1, updatedAt, masterEnabled, everEnabled, acknowledged, rules, threadOverrides }`.
//! Only canonical ASCII codes are stored; templates hold the real sentence.

use super::store::{RULES_FILE, SupportStore, now_millis};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const SUPPORT_RULES_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SupportReplyTiming {
    Immediate,
    Silent8,
    Silent20,
    Fixed30,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SupportFailoverAction {
    RetryThenHuman,
    Human,
    Fallback,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SupportFriendLimitAction {
    Stop,
    RecordOnly,
}

/// Account-level group response scope.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SupportGroupScope {
    MentionsSelf,
    MentionsSelfOrAll,
}

/// Per-group @ response range; `follow` inherits the account scope.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SupportGroupRange {
    #[default]
    Follow,
    MentionsSelf,
    MentionsSelfOrAll,
}

/// Per-thread auto-reply override.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SupportThreadOverride {
    #[default]
    Follow,
    On,
    Off,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SupportTemplate {
    pub enabled: bool,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SupportTimeWindow {
    pub enabled: bool,
    pub start: String,
    pub end: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SupportPause {
    Minutes(u32),
    Manual,
}

impl SupportPause {
    pub fn minutes(&self) -> Option<u32> {
        match self {
            Self::Minutes(value) => Some(*value),
            Self::Manual => None,
        }
    }

    pub fn is_manual(&self) -> bool {
        matches!(self, Self::Manual)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SupportHumanPause {
    pub enabled: bool,
    pub pause: SupportPause,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SupportDedupWindow {
    pub enabled: bool,
    pub window: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SupportGroupHumanPause {
    pub enabled: bool,
    pub pause: SupportPause,
}

/// One support group row in C2.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SupportGroupRule {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub selected: bool,
    #[serde(default)]
    pub mode: SupportThreadOverride,
    #[serde(default)]
    pub prompt: String,
    #[serde(default)]
    pub range: SupportGroupRange,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SupportLeadTiming {
    pub first: bool,
    pub every: bool,
    pub manual: bool,
}

/// A send switch plus the message text that will actually be sent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SupportTemplatePair {
    pub a3: SupportTemplate,
    pub b5: SupportTemplate,
}

/// The full rule matrix with the PRD item ids as field names.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SupportRules {
    #[serde(rename = "A1")]
    pub a1: bool,
    #[serde(rename = "A2")]
    pub a2: SupportReplyTiming,
    #[serde(rename = "A3")]
    pub a3: SupportTemplate,
    #[serde(rename = "A4")]
    pub a4: Vec<String>,
    #[serde(rename = "A5")]
    pub a5: SupportFailoverAction,
    #[serde(rename = "A6")]
    pub a6: String,
    #[serde(rename = "A7")]
    pub a7: Option<u32>,
    #[serde(rename = "A8")]
    pub a8: SupportTimeWindow,
    #[serde(rename = "A9")]
    pub a9: SupportTimeWindow,
    #[serde(rename = "A10")]
    pub a10: Option<u32>,
    #[serde(rename = "A11")]
    pub a11: Option<u32>,
    #[serde(rename = "A12")]
    pub a12: SupportHumanPause,
    #[serde(rename = "B1")]
    pub b1: bool,
    #[serde(rename = "B2")]
    pub b2: bool,
    #[serde(rename = "B3")]
    pub b3: String,
    #[serde(rename = "B4")]
    pub b4: String,
    #[serde(rename = "B5")]
    pub b5: SupportTemplate,
    #[serde(rename = "B6")]
    pub b6: u32,
    #[serde(rename = "B7")]
    pub b7: u32,
    #[serde(rename = "B8")]
    pub b8: SupportFriendLimitAction,
    #[serde(rename = "C1")]
    pub c1: bool,
    #[serde(rename = "C2")]
    pub c2: Vec<SupportGroupRule>,
    #[serde(rename = "C3")]
    pub c3: SupportGroupScope,
    #[serde(rename = "C4")]
    pub c4: bool,
    #[serde(rename = "C6")]
    pub c6: SupportDedupWindow,
    #[serde(rename = "C7")]
    pub c7: SupportGroupHumanPause,
    #[serde(rename = "C8")]
    pub c8: u32,
    #[serde(rename = "C9")]
    pub c9: u32,
    #[serde(rename = "D8")]
    pub d8: bool,
    #[serde(rename = "D9")]
    pub d9: SupportLeadTiming,
    #[serde(rename = "D10")]
    pub d10: bool,
}

/// PRD defaults: every auto-send switch off, every guard on.
pub fn default_support_rules() -> SupportRules {
    SupportRules {
        a1: false,
        a2: SupportReplyTiming::Silent8,
        a3: SupportTemplate {
            enabled: false,
            text: SUPPORT_A3_TEMPLATES[0].to_owned(),
        },
        a4: SUPPORT_TRANSFER_KEYWORDS
            .iter()
            .map(|word| (*word).to_owned())
            .collect(),
        a5: SupportFailoverAction::RetryThenHuman,
        a6: SUPPORT_A6_TEMPLATES[0].to_owned(),
        a7: Some(500),
        a8: SupportTimeWindow {
            enabled: false,
            start: "09:00".into(),
            end: "18:00".into(),
        },
        a9: SupportTimeWindow {
            enabled: true,
            start: "22:00".into(),
            end: "08:00".into(),
        },
        a10: Some(10),
        a11: Some(30),
        a12: SupportHumanPause {
            enabled: true,
            pause: SupportPause::Minutes(5),
        },
        b1: false,
        b2: false,
        b3: String::new(),
        b4: String::new(),
        b5: SupportTemplate {
            enabled: false,
            text: SUPPORT_B5_TEMPLATES[0].to_owned(),
        },
        b6: 5,
        b7: 20,
        b8: SupportFriendLimitAction::Stop,
        c1: false,
        c2: Vec::new(),
        c3: SupportGroupScope::MentionsSelf,
        c4: true,
        c6: SupportDedupWindow {
            enabled: true,
            window: 10,
        },
        c7: SupportGroupHumanPause {
            enabled: true,
            pause: SupportPause::Minutes(5),
        },
        c8: 6,
        c9: 20,
        d8: false,
        d9: SupportLeadTiming {
            first: true,
            every: true,
            manual: false,
        },
        d10: true,
    }
}

pub const SUPPORT_A3_TEMPLATES: [&str; 3] = [
    "您好，{客户昵称}，我是{账号昵称}的客服助手，请问有什么可以帮您？",
    "您好，已收到您的消息，我会尽快为您解答。",
    "您好，请问您咨询的产品或服务是？",
];

pub const SUPPORT_A6_TEMPLATES: [&str; 2] = [
    "您的问题我已记录，稍后由人工客服为您详细解答。",
    "抱歉，我需要确认一下，稍后回复您。",
];

pub const SUPPORT_B5_TEMPLATES: [&str; 2] = [
    "您好，很高兴认识您，请问有什么可以帮您？",
    "您好，已通过您的好友申请，请说说您的需求。",
];

/// Built-in hand-to-human keywords; all selected by default.
pub const SUPPORT_TRANSFER_KEYWORDS: [&str; 6] =
    ["退款", "投诉", "转人工", "人工客服", "律师", "报警"];

/// All 24 hour marks for the A8/A9 window dropdowns.
pub fn support_hour_options() -> Vec<String> {
    (0..24).map(|hour| format!("{hour:02}:00")).collect()
}

const A7_LIMITS: [u32; 3] = [200, 500, 1000];
const A10_LIMITS: [u32; 3] = [5, 10, 20];
const A11_LIMITS: [u32; 3] = [10, 30, 50];
const B6_LIMITS: [u32; 4] = [3, 5, 10, 20];
const B7_LIMITS: [u32; 2] = [10, 20];
const C6_WINDOWS: [u32; 2] = [10, 30];
const A12_PAUSES: [u32; 3] = [5, 15, 30];
const C7_PAUSES: [u32; 3] = [5, 15, 30];
const C8_LIMITS: [u32; 4] = [3, 6, 10, 20];
const C9_LIMITS: [u32; 3] = [10, 20, 50];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SupportRulesDocument {
    #[serde(default = "rules_version")]
    pub version: u32,
    #[serde(default)]
    pub updated_at: i64,
    #[serde(default)]
    pub master_enabled: bool,
    #[serde(default)]
    pub ever_enabled: bool,
    #[serde(default)]
    pub acknowledged: std::collections::BTreeMap<String, bool>,
    #[serde(default = "default_support_rules")]
    pub rules: SupportRules,
    #[serde(default)]
    pub thread_overrides: std::collections::BTreeMap<String, SupportThreadOverride>,
}

fn rules_version() -> u32 {
    SUPPORT_RULES_VERSION
}

impl Default for SupportRulesDocument {
    fn default() -> Self {
        Self {
            version: SUPPORT_RULES_VERSION,
            updated_at: 0,
            master_enabled: false,
            ever_enabled: false,
            acknowledged: Default::default(),
            rules: default_support_rules(),
            thread_overrides: Default::default(),
        }
    }
}

/// Shared acknowledgement key for account scope or one group.
pub fn mention_all_ack_key(group_id: Option<&str>) -> String {
    match group_id {
        Some(group) => format!("mention-all:{group}"),
        None => "mention-all".into(),
    }
}

fn is_record(value: &Value) -> bool {
    value.is_object()
}

fn pick_bool(value: Option<&Value>, fallback: bool) -> bool {
    value.and_then(Value::as_bool).unwrap_or(fallback)
}

fn pick_code<T: Copy>(value: Option<&Value>, allowed: &[(&str, T)], fallback: T) -> T {
    value
        .and_then(Value::as_str)
        .and_then(|text| {
            allowed
                .iter()
                .find(|(code, _)| *code == text)
                .map(|(_, value)| *value)
        })
        .unwrap_or(fallback)
}

fn pick_number(value: Option<&Value>, allowed: &[u32], fallback: u32) -> u32 {
    value
        .and_then(Value::as_f64)
        .filter(|number| number.is_finite())
        .map(|number| number as i64)
        .and_then(|number| u32::try_from(number).ok())
        .filter(|number| allowed.contains(number))
        .unwrap_or(fallback)
}

fn pick_nullable_number(
    value: Option<&Value>,
    allowed: &[u32],
    fallback: Option<u32>,
) -> Option<u32> {
    match value {
        Some(Value::Null) => None,
        Some(other) => {
            let number = other
                .as_f64()
                .filter(|number| number.is_finite())
                .map(|number| number as i64)
                .and_then(|number| u32::try_from(number).ok())
                .filter(|number| allowed.contains(number));
            number.or(fallback)
        }
        None => fallback,
    }
}

fn pick_finite(value: Option<&Value>, fallback: i64) -> i64 {
    value
        .and_then(Value::as_f64)
        .filter(|number| number.is_finite())
        .map(|number| number as i64)
        .unwrap_or(fallback)
}

fn pick_text(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_default()
}

fn pick_text_list(value: Option<&Value>, fallback: Vec<String>) -> Vec<String> {
    let Some(array) = value.and_then(Value::as_array) else {
        return fallback;
    };
    let mut out: Vec<String> = Vec::new();
    for item in array {
        if let Some(text) = item.as_str() {
            let trimmed = text.trim();
            if !trimmed.is_empty() && !out.iter().any(|existing| existing == trimmed) {
                out.push(trimmed.to_owned());
            }
        }
    }
    out
}

fn normalize_template(value: Option<&Value>, fallback: &SupportTemplate) -> SupportTemplate {
    let source = value.filter(|item| is_record(item));
    SupportTemplate {
        enabled: pick_bool(
            source.and_then(|item| item.get("enabled")),
            fallback.enabled,
        ),
        text: source
            .and_then(|item| item.get("text"))
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| fallback.text.clone()),
    }
}

fn normalize_window(value: Option<&Value>, fallback: &SupportTimeWindow) -> SupportTimeWindow {
    let source = value.filter(|item| is_record(item));
    let hours: Vec<String> = support_hour_options();
    let allowed: Vec<(&str, &str)> = hours
        .iter()
        .map(|hour| (hour.as_str(), hour.as_str()))
        .collect();
    SupportTimeWindow {
        enabled: pick_bool(
            source.and_then(|item| item.get("enabled")),
            fallback.enabled,
        ),
        start: pick_code(
            source.and_then(|item| item.get("start")),
            &allowed,
            fallback.start.as_str(),
        )
        .to_owned(),
        end: pick_code(
            source.and_then(|item| item.get("end")),
            &allowed,
            fallback.end.as_str(),
        )
        .to_owned(),
    }
}

fn normalize_pause(
    value: Option<&Value>,
    allowed: &[u32],
    fallback: &SupportPause,
) -> SupportPause {
    let source = value.filter(|item| is_record(item));
    match source.and_then(|item| item.get("pause")) {
        Some(Value::String(text)) if text == "manual" => SupportPause::Manual,
        Some(other) => {
            let fallback_minutes = match fallback {
                SupportPause::Manual => 5,
                SupportPause::Minutes(minutes) => *minutes,
            };
            SupportPause::Minutes(pick_number(Some(other), allowed, fallback_minutes))
        }
        None => fallback.clone(),
    }
}

fn normalize_dedup(value: Option<&Value>, fallback: &SupportDedupWindow) -> SupportDedupWindow {
    let source = value.filter(|item| is_record(item));
    SupportDedupWindow {
        enabled: pick_bool(
            source.and_then(|item| item.get("enabled")),
            fallback.enabled,
        ),
        window: pick_number(
            source.and_then(|item| item.get("window")),
            &C6_WINDOWS,
            fallback.window,
        ),
    }
}

fn normalize_group_rule(value: &Value) -> Option<SupportGroupRule> {
    if !is_record(value) {
        return None;
    }
    let id = value
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if id.is_empty() {
        return None;
    }
    let range_codes = [
        ("follow", SupportGroupRange::Follow),
        ("mentions_self", SupportGroupRange::MentionsSelf),
        ("mentions_self_or_all", SupportGroupRange::MentionsSelfOrAll),
    ];
    let override_codes = [
        ("follow", SupportThreadOverride::Follow),
        ("on", SupportThreadOverride::On),
        ("off", SupportThreadOverride::Off),
    ];
    Some(SupportGroupRule {
        id: id.to_owned(),
        name: pick_text(value.get("name")),
        selected: value.get("selected").and_then(Value::as_bool) == Some(true),
        mode: pick_code(
            value.get("mode"),
            &override_codes,
            SupportThreadOverride::Follow,
        ),
        prompt: pick_text(value.get("prompt")),
        range: pick_code(value.get("range"), &range_codes, SupportGroupRange::Follow),
    })
}

fn normalize_rules(raw: Option<&Value>) -> SupportRules {
    let default = default_support_rules();
    let source = raw.filter(|item| is_record(item));
    let get = |key: &str| source.and_then(|item| item.get(key));
    let reply_timings = [
        ("immediate", SupportReplyTiming::Immediate),
        ("silent8", SupportReplyTiming::Silent8),
        ("silent20", SupportReplyTiming::Silent20),
        ("fixed30", SupportReplyTiming::Fixed30),
    ];
    let failovers = [
        ("retry_then_human", SupportFailoverAction::RetryThenHuman),
        ("human", SupportFailoverAction::Human),
        ("fallback", SupportFailoverAction::Fallback),
    ];
    let friend_limits = [
        ("stop", SupportFriendLimitAction::Stop),
        ("record_only", SupportFriendLimitAction::RecordOnly),
    ];
    let group_scopes = [
        ("mentions_self", SupportGroupScope::MentionsSelf),
        ("mentions_self_or_all", SupportGroupScope::MentionsSelfOrAll),
    ];
    let c2 = get("C2")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(normalize_group_rule).collect())
        .unwrap_or_default();
    let d9_raw = get("D9").filter(|item| is_record(item));
    SupportRules {
        a1: pick_bool(get("A1"), default.a1),
        a2: pick_code(get("A2"), &reply_timings, default.a2),
        a3: normalize_template(get("A3"), &default.a3),
        a4: pick_text_list(get("A4"), default.a4),
        a5: pick_code(get("A5"), &failovers, default.a5),
        a6: get("A6")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or(default.a6),
        a7: pick_nullable_number(get("A7"), &A7_LIMITS, default.a7),
        a8: normalize_window(get("A8"), &default.a8),
        a9: normalize_window(get("A9"), &default.a9),
        a10: pick_nullable_number(get("A10"), &A10_LIMITS, default.a10),
        a11: pick_nullable_number(get("A11"), &A11_LIMITS, default.a11),
        a12: SupportHumanPause {
            enabled: pick_bool(
                get("A12")
                    .filter(|item| is_record(item))
                    .and_then(|item| item.get("enabled")),
                default.a12.enabled,
            ),
            pause: normalize_pause(get("A12"), &A12_PAUSES, &default.a12.pause),
        },
        b1: pick_bool(get("B1"), default.b1),
        b2: pick_bool(get("B2"), default.b2),
        b3: get("B3")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or(default.b3),
        b4: get("B4")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or(default.b4),
        b5: normalize_template(get("B5"), &default.b5),
        b6: pick_number(get("B6"), &B6_LIMITS, default.b6),
        b7: pick_number(get("B7"), &B7_LIMITS, default.b7),
        b8: pick_code(get("B8"), &friend_limits, default.b8),
        c1: pick_bool(get("C1"), default.c1),
        c2,
        c3: pick_code(get("C3"), &group_scopes, default.c3),
        c4: pick_bool(get("C4"), default.c4),
        c6: normalize_dedup(get("C6"), &default.c6),
        c7: SupportGroupHumanPause {
            enabled: pick_bool(
                get("C7")
                    .filter(|item| is_record(item))
                    .and_then(|item| item.get("enabled")),
                default.c7.enabled,
            ),
            pause: normalize_pause(get("C7"), &C7_PAUSES, &default.c7.pause),
        },
        c8: pick_number(get("C8"), &C8_LIMITS, default.c8),
        c9: pick_number(get("C9"), &C9_LIMITS, default.c9),
        d8: pick_bool(get("D8"), default.d8),
        d9: SupportLeadTiming {
            first: pick_bool(d9_raw.and_then(|item| item.get("first")), default.d9.first),
            every: pick_bool(d9_raw.and_then(|item| item.get("every")), default.d9.every),
            manual: pick_bool(
                d9_raw.and_then(|item| item.get("manual")),
                default.d9.manual,
            ),
        },
        d10: pick_bool(get("D10"), default.d10),
    }
}

fn normalize_acknowledged(raw: Option<&Value>) -> std::collections::BTreeMap<String, bool> {
    let mut out = std::collections::BTreeMap::new();
    if let Some(map) = raw.and_then(Value::as_object) {
        for (key, value) in map {
            if !key.is_empty()
                && let Some(flag) = value.as_bool()
            {
                out.insert(key.clone(), flag);
            }
        }
    }
    out
}

fn normalize_thread_overrides(
    raw: Option<&Value>,
) -> std::collections::BTreeMap<String, SupportThreadOverride> {
    let mut out = std::collections::BTreeMap::new();
    if let Some(map) = raw.and_then(Value::as_object) {
        for (key, value) in map {
            if key.is_empty() {
                continue;
            }
            match value.as_str() {
                Some("on") => {
                    out.insert(key.clone(), SupportThreadOverride::On);
                }
                Some("off") => {
                    out.insert(key.clone(), SupportThreadOverride::Off);
                }
                Some("follow") => {
                    out.insert(key.clone(), SupportThreadOverride::Follow);
                }
                _ => {}
            }
        }
    }
    out
}

/// Rebuild a stored document from scratch; unusable input yields defaults.
pub fn normalize_rules_document(raw: Option<&Value>) -> SupportRulesDocument {
    let Some(source) = raw.filter(|item| is_record(item)) else {
        return SupportRulesDocument::default();
    };
    if source.get("version").and_then(Value::as_u64) != Some(u64::from(SUPPORT_RULES_VERSION)) {
        return SupportRulesDocument::default();
    }
    SupportRulesDocument {
        version: SUPPORT_RULES_VERSION,
        updated_at: pick_finite(source.get("updatedAt"), 0),
        master_enabled: pick_bool(source.get("masterEnabled"), false),
        ever_enabled: source.get("everEnabled").and_then(Value::as_bool) == Some(true),
        acknowledged: normalize_acknowledged(source.get("acknowledged")),
        rules: normalize_rules(source.get("rules")),
        thread_overrides: normalize_thread_overrides(source.get("threadOverrides")),
    }
}

fn parse_document(raw: &str) -> SupportRulesDocument {
    if raw.is_empty() {
        return SupportRulesDocument::default();
    }
    match serde_json::from_str::<Value>(raw) {
        Ok(value) => normalize_rules_document(Some(&value)),
        Err(_) => SupportRulesDocument::default(),
    }
}

fn serialize(document: &SupportRulesDocument) -> String {
    serde_json::to_string(document).unwrap_or_default()
}

/// True once this account has any stored rule document, valid or not.
pub fn has_stored_support_rules(store: &SupportStore, account: &str) -> bool {
    !store.read_raw(account, RULES_FILE).is_empty()
}

/// Read one account's rules; stored values merge over the PRD defaults.
pub fn load_support_rules(store: &SupportStore, account: &str) -> SupportRulesDocument {
    parse_document(&store.read_raw(account, RULES_FILE))
}

/// Whether any automatic switch is on (the pause-skip audit log gate).
pub fn has_enabled_auto_switch(rules: &SupportRules) -> bool {
    rules.a1 || rules.b1 || rules.c1 || rules.d8 || rules.a3.enabled || rules.b5.enabled
}

/// The stored override for a thread; absence means follow the account.
pub fn thread_override_for(
    document: &SupportRulesDocument,
    thread_id: &str,
) -> SupportThreadOverride {
    document
        .thread_overrides
        .get(thread_id)
        .copied()
        .unwrap_or(SupportThreadOverride::Follow)
}

/// Whether automatic single-chat replies may run for one thread.
pub fn effective_auto_reply_enabled(document: &SupportRulesDocument, thread_id: &str) -> bool {
    if !document.master_enabled {
        return false;
    }
    match thread_override_for(document, thread_id) {
        SupportThreadOverride::On => true,
        SupportThreadOverride::Off => false,
        SupportThreadOverride::Follow => document.rules.a1,
    }
}

fn write_rules_document(
    store: &SupportStore,
    account: &str,
    document: SupportRulesDocument,
) -> SupportRulesDocument {
    store.transact_keep(account, RULES_FILE, |_| {
        let mut next = document.clone();
        next.version = SUPPORT_RULES_VERSION;
        next.updated_at = now_millis();
        (Some(serialize(&next)), next)
    })
}

/// Persist the complete document and bump `updatedAt`. `everEnabled` is derived
/// here and sticky: it turns on only when a saved document actually enables an
/// automatic switch. Acknowledgement invalidation is directional: a mention-all
/// key is cleared only when its scope stops carrying `mentions_self_or_all`.
pub fn save_support_rules(
    store: &SupportStore,
    account: &str,
    document: SupportRulesDocument,
) -> SupportRulesDocument {
    let stored = load_support_rules(store, account);
    let mut next = document;
    next.version = SUPPORT_RULES_VERSION;
    next.ever_enabled = stored.ever_enabled || has_enabled_auto_switch(&next.rules);
    if stored.rules.c3 == SupportGroupScope::MentionsSelfOrAll
        && next.rules.c3 != SupportGroupScope::MentionsSelfOrAll
    {
        next.acknowledged.remove(&mention_all_ack_key(None));
    }
    let before: std::collections::BTreeMap<&str, SupportGroupRange> = stored
        .rules
        .c2
        .iter()
        .map(|row| (row.id.as_str(), row.range))
        .collect();
    let after: std::collections::BTreeMap<&str, SupportGroupRange> = next
        .rules
        .c2
        .iter()
        .map(|row| (row.id.as_str(), row.range))
        .collect();
    let mut group_ids: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    group_ids.extend(before.keys().copied());
    group_ids.extend(after.keys().copied());
    for group_id in group_ids {
        if before.get(group_id) == Some(&SupportGroupRange::MentionsSelfOrAll)
            && after.get(group_id) != Some(&SupportGroupRange::MentionsSelfOrAll)
        {
            next.acknowledged
                .remove(&mention_all_ack_key(Some(group_id)));
        }
    }
    write_rules_document(store, account, next)
}

/// Flip the master switch (one-click pause); never sets `everEnabled` alone.
pub fn set_master_enabled(
    store: &SupportStore,
    account: &str,
    enabled: bool,
) -> SupportRulesDocument {
    let mut current = load_support_rules(store, account);
    current.master_enabled = enabled;
    save_support_rules(store, account, current)
}

/// Record one thread's A1 override; `Follow` removes the entry.
pub fn set_thread_override(
    store: &SupportStore,
    account: &str,
    thread_id: &str,
    override_value: SupportThreadOverride,
) -> SupportRulesDocument {
    let mut current = load_support_rules(store, account);
    if thread_id.is_empty() {
        return current;
    }
    if override_value == SupportThreadOverride::Follow {
        current.thread_overrides.remove(thread_id);
    } else {
        current
            .thread_overrides
            .insert(thread_id.to_owned(), override_value);
    }
    save_support_rules(store, account, current)
}

/// Restore safe defaults: master off, all auto switches off, acknowledgements
/// and thread overrides cleared, `everEnabled` reset. Leads are a separate key.
pub fn reset_support_rules(store: &SupportStore, account: &str) -> SupportRulesDocument {
    write_rules_document(store, account, SupportRulesDocument::default())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (SupportStore, tempfile::TempDir) {
        let dir = tempfile::tempdir().expect("tempdir");
        (SupportStore::with_root(dir.path()), dir)
    }

    #[test]
    fn defaults_match_prd_matrix() {
        let d = default_support_rules();
        assert!(!d.a1 && !d.b1 && !d.c1 && !d.d8);
        assert_eq!(d.a2, SupportReplyTiming::Silent8);
        assert_eq!(d.a3.text, SUPPORT_A3_TEMPLATES[0]);
        assert_eq!(d.a4.len(), 6);
        assert_eq!(d.a5, SupportFailoverAction::RetryThenHuman);
        assert_eq!(d.a7, Some(500));
        assert!(d.a9.enabled);
        assert!(!d.a8.enabled);
        assert_eq!(d.a10, Some(10));
        assert_eq!(d.a11, Some(30));
        assert_eq!(d.b6, 5);
        assert_eq!(d.b7, 20);
        assert_eq!(d.b8, SupportFriendLimitAction::Stop);
        assert_eq!(d.c3, SupportGroupScope::MentionsSelf);
        assert!(d.c4);
        assert!(d.c6.enabled);
        assert_eq!(d.c6.window, 10);
        assert_eq!(d.c8, 6);
        assert_eq!(d.c9, 20);
        assert!(d.d9.first);
        assert!(d.d9.every);
        assert!(!d.d9.manual);
        assert!(d.d10);
    }

    #[test]
    fn save_sets_sticky_ever_enabled_and_normalizes_fields() {
        let (store, _dir) = store();
        let mut doc = SupportRulesDocument::default();
        doc.rules.a1 = true;
        let saved = save_support_rules(&store, "acct", doc);
        assert!(saved.ever_enabled);
        let mut off = load_support_rules(&store, "acct");
        off.rules.a1 = false;
        let saved = save_support_rules(&store, "acct", off);
        assert!(saved.ever_enabled);
        assert!(has_stored_support_rules(&store, "acct"));
    }

    #[test]
    fn reset_clears_ever_enabled_and_acknowledgements() {
        let (store, _dir) = store();
        let mut doc = SupportRulesDocument::default();
        doc.rules.a1 = true;
        doc.acknowledged.insert("reply".into(), true);
        save_support_rules(&store, "acct", doc);
        let reset = reset_support_rules(&store, "acct");
        assert!(!reset.ever_enabled);
        assert!(!reset.master_enabled);
        assert!(reset.acknowledged.is_empty());
        assert!(reset.rules.a4.len() == 6);
    }

    #[test]
    fn mention_all_ack_retires_when_scope_drops_everyone() {
        let (store, _dir) = store();
        let mut doc = SupportRulesDocument::default();
        doc.rules.c3 = SupportGroupScope::MentionsSelfOrAll;
        doc.acknowledged.insert(mention_all_ack_key(None), true);
        let saved = save_support_rules(&store, "acct", doc);
        assert_eq!(saved.acknowledged.get("mention-all"), Some(&true));
        let mut drop = saved.clone();
        drop.rules.c3 = SupportGroupScope::MentionsSelf;
        let saved = save_support_rules(&store, "acct", drop);
        assert!(!saved.acknowledged.contains_key("mention-all"));
    }

    #[test]
    fn effective_auto_reply_honours_override_and_master() {
        let mut rules = default_support_rules();
        rules.a1 = true;
        let mut doc = SupportRulesDocument {
            master_enabled: true,
            rules,
            ..Default::default()
        };
        assert!(effective_auto_reply_enabled(&doc, "t1"));
        doc.thread_overrides
            .insert("t1".into(), SupportThreadOverride::Off);
        assert!(!effective_auto_reply_enabled(&doc, "t1"));
        doc.thread_overrides
            .insert("t2".into(), SupportThreadOverride::On);
        doc.rules.a1 = false;
        assert!(effective_auto_reply_enabled(&doc, "t2"));
        doc.master_enabled = false;
        assert!(!effective_auto_reply_enabled(&doc, "t2"));
    }

    #[test]
    fn set_master_and_thread_override() {
        let (store, _dir) = store();
        let doc = set_master_enabled(&store, "acct", true);
        assert!(doc.master_enabled);
        assert!(!doc.ever_enabled);
        let doc = set_thread_override(&store, "acct", "t1", SupportThreadOverride::On);
        assert_eq!(
            doc.thread_overrides.get("t1"),
            Some(&SupportThreadOverride::On)
        );
        let doc = set_thread_override(&store, "acct", "t1", SupportThreadOverride::Follow);
        assert!(!doc.thread_overrides.contains_key("t1"));
    }

    #[test]
    fn normalizes_corrupt_and_retired_values_field_by_field() {
        let (store, _dir) = store();
        let raw = r#"{"version":1,"masterEnabled":true,"everEnabled":true,"acknowledged":{"reply":true,"bad":"yes"},"rules":{"A2":"bogus","B7":50,"A4":["退款","","退款",3],"C3":"bad","C6":{"enabled":true,"window":10},"D9":{"first":false,"every":false,"manual":true}},"threadOverrides":{"t1":"on","t2":"weird"}}"#;
        std::fs::create_dir_all(store.root().join("acct")).unwrap();
        std::fs::write(store.root().join("acct").join(RULES_FILE), raw).unwrap();
        let doc = load_support_rules(&store, "acct");
        assert_eq!(doc.rules.a2, SupportReplyTiming::Silent8);
        assert_eq!(doc.rules.b7, 20);
        assert_eq!(doc.rules.a4, vec!["退款"]);
        assert_eq!(doc.rules.c3, SupportGroupScope::MentionsSelf);
        assert!(doc.rules.d9.manual);
        assert_eq!(
            doc.thread_overrides.get("t1"),
            Some(&SupportThreadOverride::On)
        );
        assert!(!doc.thread_overrides.contains_key("t2"));
        assert_eq!(doc.acknowledged.len(), 1);
    }
}
