//! Shared risk controls for the support automation: frequency layers, quiet and
//! work hours, hand-to-human keywords, output gate, human pause and reply
//! schedule. Pure, dependency-free (except regex), no storage, no timers.

use super::rules::{SupportFailoverAction, SupportReplyTiming, SupportRulesDocument};
use super::store::local_clock;
use regex::Regex;

const SECOND_MS: i64 = 1_000;
const MINUTE_MS: i64 = 60 * SECOND_MS;
const HOUR_MS: i64 = 60 * MINUTE_MS;
const DAY_MS: i64 = 24 * HOUR_MS;

/// Silent modes may never wait longer than this from the first unanswered message.
pub const SILENT_REPLY_CAP_MS: i64 = 60_000;
/// Fixed timing anchors on the first message and adds exactly this delay.
pub const FIXED_REPLY_DELAY_MS: i64 = 30_000;

/// A2 reply timing: right away, after N seconds of silence, or a fixed 30 s delay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SupportFrequencyLimits {
    PerThreadHour(Option<u32>),
    PerCustomerDay(Option<u32>),
    PerGroupHour(Option<u32>),
    AccountGroupHour(Option<u32>),
}

/// The four frequency layers, in the order they are evaluated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrequencyLayer {
    Thread,
    Customer,
    Group,
    Account,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SupportFrequencyLimitSet {
    pub per_thread_hour: Option<u32>,
    pub per_customer_day: Option<u32>,
    pub per_group_hour: Option<u32>,
    pub account_group_hour: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrequencyCheck {
    Allowed,
    Blocked {
        layer: FrequencyLayer,
        limit: u32,
        count: u32,
    },
}

/// Direct-chat frequency ceilings: the group layers are structurally unreachable.
pub fn direct_frequency_limits(doc: &SupportRulesDocument) -> SupportFrequencyLimitSet {
    SupportFrequencyLimitSet {
        per_thread_hour: doc.rules.a10,
        per_customer_day: doc.rules.a11,
        per_group_hour: None,
        account_group_hour: None,
    }
}

/// Group frequency ceilings; a missing or negative value tightens to 0.
pub fn group_frequency_limits(doc: &SupportRulesDocument) -> SupportFrequencyLimitSet {
    let ceiling = |value: u32| Some(value);
    SupportFrequencyLimitSet {
        per_thread_hour: None,
        per_customer_day: None,
        per_group_hour: ceiling(doc.rules.c8),
        account_group_hour: ceiling(doc.rules.c9),
    }
}

/// Timestamps inside a trailing window: `now - window_ms <= t <= now`, open at
/// the old end. Future and non-finite timestamps never count.
pub fn count_within_window(timestamps: &[i64], now: i64, window_ms: i64) -> u32 {
    if window_ms <= 0 {
        return 0;
    }
    timestamps
        .iter()
        .filter(|timestamp| {
            let timestamp = **timestamp;
            timestamp <= now && now - timestamp < window_ms
        })
        .count() as u32
}

/// Checks the four frequency layers in order and stops at the first used up.
pub fn check_frequency(input: FrequencyInput) -> FrequencyCheck {
    let layers = [
        (
            FrequencyLayer::Thread,
            input.limits.per_thread_hour,
            &input.thread_sent_at,
            HOUR_MS,
        ),
        (
            FrequencyLayer::Customer,
            input.limits.per_customer_day,
            &input.customer_sent_at,
            DAY_MS,
        ),
        (
            FrequencyLayer::Group,
            input.limits.per_group_hour,
            &input.group_sent_at,
            HOUR_MS,
        ),
        (
            FrequencyLayer::Account,
            input.limits.account_group_hour,
            &input.account_group_sent_at,
            HOUR_MS,
        ),
    ];
    for (layer, limit, sent_at, window_ms) in layers {
        let Some(limit) = limit else {
            continue;
        };
        let count = count_within_window(sent_at, input.now, window_ms);
        if count >= limit {
            return FrequencyCheck::Blocked {
                layer,
                limit,
                count,
            };
        }
    }
    FrequencyCheck::Allowed
}

pub struct FrequencyInput<'a> {
    pub now: i64,
    pub limits: SupportFrequencyLimitSet,
    pub thread_sent_at: &'a [i64],
    pub customer_sent_at: &'a [i64],
    pub group_sent_at: &'a [i64],
    pub account_group_sent_at: &'a [i64],
}

fn clock_minutes(value: &str) -> Option<i64> {
    let trimmed = value.trim();
    let (hour, minute) = trimmed.split_once(':')?;
    let hour: i64 = hour.trim().parse().ok()?;
    let minute: i64 = minute.trim().parse().ok()?;
    if !(0..=23).contains(&hour) || !(0..=59).contains(&minute) {
        return None;
    }
    Some(hour * 60 + minute)
}

fn local_day_minutes(now: i64) -> i64 {
    let (_, _, _, hour, minute) = local_clock(now);
    i64::from(hour) * 60 + i64::from(minute)
}

/// Whether `now` falls in a `[start, end)` window on the local clock; a window
/// whose start is later than its end wraps midnight. `start == end` is empty.
pub fn is_in_time_range(now: i64, start: &str, end: &str) -> bool {
    let (Some(start), Some(end)) = (clock_minutes(start), clock_minutes(end)) else {
        return false;
    };
    if start == end {
        return false;
    }
    let minute = local_day_minutes(now);
    if start < end {
        minute >= start && minute < end
    } else {
        minute >= start || minute < end
    }
}

/// A9: inside the quiet window means "queue only, never auto-send".
pub fn is_quiet_hours(now: i64, window: &super::rules::SupportTimeWindow) -> bool {
    window.enabled && is_in_time_range(now, &window.start, &window.end)
}

/// A8: whether an automatic send is allowed by the work-hours setting.
pub fn allows_auto_send_by_work_hours(now: i64, window: &super::rules::SupportTimeWindow) -> bool {
    if !window.enabled {
        return true;
    }
    is_in_time_range(now, &window.start, &window.end)
}

fn keyword_form(value: &str) -> String {
    value.trim().to_lowercase()
}

/// ASCII-only keywords are Latin words and need a word boundary.
fn is_latin_word(needle: &str) -> bool {
    needle.is_ascii()
}

fn is_word_boundary(message: &[char], index: usize) -> bool {
    if index > message.len() {
        return false;
    }
    let word = |ch: char| ch.is_ascii_alphanumeric();
    let before = message.get(index.wrapping_sub(1)).copied();
    let after = message.get(index).copied();
    match (before, after) {
        (None, _) | (_, None) => true,
        (Some(before), Some(after)) => !word(before) || !word(after),
    }
}

const HUMAN_COMPOUNDS_AFTER: [&str; 6] = ["呼吸", "降雨", "流产", "成本", "智", "驾驶"];
const HUMAN_NEGATION_SUFFIXES: [&str; 12] = [
    "不用",
    "不要",
    "无需",
    "不需要",
    "别转",
    "别",
    "莫",
    "勿",
    "非",
    "不",
    "无",
    "没",
];

fn occurrence_counts(message: &[char], needle: &[char], start: usize) -> bool {
    let end = start + needle.len();
    if is_latin_word(&needle.iter().collect::<String>())
        && (!is_word_boundary(message, start) || !is_word_boundary(message, end))
    {
        return false;
    }
    // Only keywords containing 「人工」 get the compound and negation exclusions.
    let human: Vec<char> = "人工".chars().collect();
    let Some(human_at) = find_chars(message, &human, start) else {
        return true;
    };
    if human_at >= end {
        return true;
    }
    // Compound word before (人工智能, 人工呼吸...)
    let compound_chars: Vec<char> = "智能".chars().collect();
    if human_at >= compound_chars.len()
        && message[human_at - compound_chars.len()..human_at] == compound_chars[..]
    {
        return false;
    }
    // Compound word after (人工呼吸, 人工降雨...)
    for compound in HUMAN_COMPOUNDS_AFTER {
        let compound_chars: Vec<char> = compound.chars().collect();
        let tail = &message[end..(end + compound_chars.len()).min(message.len())];
        if tail.starts_with(&compound_chars[..]) {
            return false;
        }
    }
    // Negation within the window immediately before 「人工」.
    for cue in HUMAN_NEGATION_SUFFIXES {
        let cue_chars: Vec<char> = cue.chars().collect();
        if human_at >= cue_chars.len()
            && message[human_at - cue_chars.len()..human_at] == cue_chars[..]
        {
            return false;
        }
    }
    true
}

fn find_chars(haystack: &[char], needle: &[char], from: usize) -> Option<usize> {
    if needle.is_empty() || from > haystack.len() || needle.len() > haystack.len() {
        return None;
    }
    (from..=haystack.len() - needle.len())
        .find(|start| haystack[*start..*start + needle.len()] == needle[..])
}

fn keyword_hits(message: &[char], needle: &str) -> bool {
    let needle_chars: Vec<char> = needle.chars().collect();
    if needle_chars.is_empty() {
        return false;
    }
    let mut from = 0usize;
    while let Some(at) = find_chars(message, &needle_chars, from) {
        if occurrence_counts(message, &needle_chars, at) {
            return true;
        }
        from = at + 1;
    }
    false
}

/// A4: the first configured keyword the message asks for a person with, or `None`.
/// Case-insensitive; Latin keywords need a word boundary; 「人工」 compounds and
/// negations are excluded.
pub fn hit_human_keyword(text: &str, keywords: &[String]) -> Option<String> {
    let message: Vec<char> = keyword_form(text).chars().collect();
    if message.is_empty() {
        return None;
    }
    for keyword in keywords {
        let needle = keyword_form(keyword);
        if needle.is_empty() {
            continue;
        }
        if keyword_hits(&message, &needle) {
            return Some(keyword.clone());
        }
    }
    None
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AutoReplyCheck {
    Ok { text: String },
    Empty,
    TooLong,
    HasLink,
    HasContact,
}

impl AutoReplyCheck {
    pub fn reason(&self) -> Option<&'static str> {
        match self {
            Self::Ok { .. } => None,
            Self::Empty => Some("empty"),
            Self::TooLong => Some("too_long"),
            Self::HasLink => Some("has_link"),
            Self::HasContact => Some("has_contact"),
        }
    }
}

fn link_regex() -> &'static Regex {
    static LINK: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    LINK.get_or_init(|| {
        Regex::new(
            r"(?i)(?:https?://|ftp://|www\.)[^\s]+|(?:^|[^a-z0-9_])(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z]{2,}(?::\d+)?(?:/[^\s]*)?",
        )
        .expect("link regex")
    })
}

fn contact_regex() -> &'static Regex {
    static CONTACT: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    CONTACT.get_or_init(|| {
        Regex::new(
            r"(?i)(1[3-9]\d{9}|[\w.+-]+@[\w-]+\.[\w.-]+|(qq|wechat|weixin|vx|微信|威信|扣扣)\s*[:：号]?\s*[a-z0-9_-]{4,})",
        )
        .expect("contact regex")
    })
}

/// Output gate for one generated reply (A7 plus link/contact checks). The text
/// is trimmed first; `limit` `None` is unlimited.
pub fn check_auto_reply_output(text: &str, limit: Option<u32>) -> AutoReplyCheck {
    let cleaned = text.trim();
    if cleaned.is_empty() {
        return AutoReplyCheck::Empty;
    }
    if let Some(limit) = limit
        && limit > 0
        && cleaned.encode_utf16().count() > limit as usize
    {
        return AutoReplyCheck::TooLong;
    }
    if link_regex().is_match(cleaned) {
        return AutoReplyCheck::HasLink;
    }
    if contact_regex().is_match(cleaned) {
        return AutoReplyCheck::HasContact;
    }
    AutoReplyCheck::Ok {
        text: cleaned.to_owned(),
    }
}

/// A12/C7: whether a human spoke recently enough that automation stands down.
/// `None` pause means `'off'`; `Some(None)` means `'manual'` (until resumed).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HumanPauseChoice {
    Off,
    Minutes(u32),
    Manual,
}

pub fn is_human_pause_active(
    now: i64,
    last_human_at: Option<i64>,
    pause: HumanPauseChoice,
) -> bool {
    let Some(last_human_at) = last_human_at else {
        return false;
    };
    match pause {
        HumanPauseChoice::Off => false,
        HumanPauseChoice::Manual => true,
        HumanPauseChoice::Minutes(minutes) => now - last_human_at < i64::from(minutes) * MINUTE_MS,
    }
}

/// When the next auto reply is due, as an absolute timestamp.
pub fn next_auto_reply_due_at(
    timing: SupportReplyTiming,
    first_incoming_at: i64,
    last_incoming_at: Option<i64>,
) -> i64 {
    let last = last_incoming_at.unwrap_or(first_incoming_at);
    match timing {
        SupportReplyTiming::Immediate => last,
        SupportReplyTiming::Silent8 => {
            (last + 8 * SECOND_MS).min(first_incoming_at + SILENT_REPLY_CAP_MS)
        }
        SupportReplyTiming::Silent20 => {
            (last + 20 * SECOND_MS).min(first_incoming_at + SILENT_REPLY_CAP_MS)
        }
        SupportReplyTiming::Fixed30 => first_incoming_at + FIXED_REPLY_DELAY_MS,
    }
}

/// Pure due check for the wake-up pass.
pub fn is_auto_reply_due(now: i64, due_at: i64) -> bool {
    now >= due_at
}

/// Failover action from the rule matrix.
pub fn failover_action(doc: &SupportRulesDocument) -> SupportFailoverAction {
    doc.rules.a5
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_counts_open_at_old_end() {
        assert_eq!(count_within_window(&[100, 200], 300, 200), 1);
        assert_eq!(count_within_window(&[100, 200], 300, 201), 2);
        assert_eq!(count_within_window(&[100, 500], 300, 200), 0);
        assert_eq!(count_within_window(&[100], 300, 0), 0);
    }

    #[test]
    fn frequency_checks_layers_in_order() {
        let limits = SupportFrequencyLimitSet {
            per_thread_hour: Some(2),
            per_customer_day: Some(1),
            per_group_hour: None,
            account_group_hour: None,
        };
        let now = 10 * HOUR_MS;
        assert_eq!(
            check_frequency(FrequencyInput {
                now,
                limits,
                thread_sent_at: &[now - 10],
                customer_sent_at: &[],
                group_sent_at: &[],
                account_group_sent_at: &[],
            }),
            FrequencyCheck::Allowed
        );
        assert_eq!(
            check_frequency(FrequencyInput {
                now,
                limits,
                thread_sent_at: &[],
                customer_sent_at: &[now - 10],
                group_sent_at: &[],
                account_group_sent_at: &[],
            }),
            FrequencyCheck::Blocked {
                layer: FrequencyLayer::Customer,
                limit: 1,
                count: 1
            }
        );
        assert_eq!(
            check_frequency(FrequencyInput {
                now,
                limits,
                thread_sent_at: &[now - 1, now - 2],
                customer_sent_at: &[],
                group_sent_at: &[],
                account_group_sent_at: &[],
            }),
            FrequencyCheck::Blocked {
                layer: FrequencyLayer::Thread,
                limit: 2,
                count: 2
            }
        );
    }

    #[test]
    fn quiet_and_work_hours_wrap_midnight() {
        let window = crate::support::rules::SupportTimeWindow {
            enabled: true,
            start: "22:00".into(),
            end: "08:00".into(),
        };
        assert!(is_quiet_hours(midnight_local(23, 0), &window));
        assert!(is_quiet_hours(midnight_local(7, 59), &window));
        assert!(!is_quiet_hours(midnight_local(8, 0), &window));
        assert!(!is_quiet_hours(midnight_local(12, 0), &window));
        let work = crate::support::rules::SupportTimeWindow {
            enabled: true,
            start: "09:00".into(),
            end: "18:00".into(),
        };
        assert!(allows_auto_send_by_work_hours(midnight_local(9, 0), &work));
        assert!(!allows_auto_send_by_work_hours(
            midnight_local(18, 0),
            &work
        ));
        let off = crate::support::rules::SupportTimeWindow {
            enabled: false,
            start: "09:00".into(),
            end: "09:00".into(),
        };
        assert!(allows_auto_send_by_work_hours(midnight_local(3, 0), &off));
    }

    fn midnight_local(hour: u8, minute: u8) -> i64 {
        // Build a local wall-clock stamp by starting from a known local day and
        // searching for the matching hour/minute.
        let base = crate::support::store::now_millis();
        let day_start = base
            - (i64::from(crate::support::store::local_clock(base).3) * HOUR_MS)
            - (i64::from(crate::support::store::local_clock(base).4) * MINUTE_MS);
        day_start + i64::from(hour) * HOUR_MS + i64::from(minute) * MINUTE_MS
    }

    #[test]
    fn keywords_match_and_skip_compounds_and_negations() {
        let builtins: Vec<String> = crate::support::rules::SUPPORT_TRANSFER_KEYWORDS
            .iter()
            .map(|word| (*word).to_owned())
            .collect();
        assert_eq!(
            hit_human_keyword("我要退款", &builtins).as_deref(),
            Some("退款")
        );
        assert_eq!(
            hit_human_keyword(" 请转人工 谢谢 ", &builtins).as_deref(),
            Some("转人工")
        );
        assert_eq!(
            hit_human_keyword("please REFUND me", &["refund".into()]).as_deref(),
            Some("refund")
        );
        assert_eq!(hit_human_keyword("REFUNDED", &["refund".into()]), None);
        assert_eq!(
            hit_human_keyword("我想用人工智能助手", &["人工".into()]),
            None
        );
        assert_eq!(hit_human_keyword("不用人工客服", &["人工".into()]), None);
        assert_eq!(hit_human_keyword("别转人工", &["转人工".into()]), None);
        assert_eq!(
            hit_human_keyword("我想转人工", &["转人工".into()]).as_deref(),
            Some("转人工")
        );
        assert_eq!(
            hit_human_keyword("请转人工客服", &["人工".into()]).as_deref(),
            Some("人工")
        );
        assert_eq!(hit_human_keyword("今天天气不错", &builtins), None);
    }

    #[test]
    fn output_gate_checks_empty_length_link_contact() {
        assert_eq!(
            check_auto_reply_output("  好的  ", Some(10)),
            AutoReplyCheck::Ok {
                text: "好的".into()
            }
        );
        assert_eq!(
            check_auto_reply_output("  ", Some(10)),
            AutoReplyCheck::Empty
        );
        assert_eq!(
            check_auto_reply_output("12345", Some(4)),
            AutoReplyCheck::TooLong
        );
        assert_eq!(
            check_auto_reply_output("联系 https://example.com", None),
            AutoReplyCheck::HasLink
        );
        assert_eq!(
            check_auto_reply_output("加我微信: wxid_abcd", None),
            AutoReplyCheck::HasContact
        );
        assert_eq!(
            check_auto_reply_output("123456", None),
            AutoReplyCheck::Ok {
                text: "123456".into()
            }
        );
    }

    #[test]
    fn human_pause_respects_manual_and_numeric_windows() {
        let now = 10 * MINUTE_MS;
        assert!(!is_human_pause_active(
            now,
            None,
            HumanPauseChoice::Minutes(5)
        ));
        assert!(!is_human_pause_active(
            now,
            Some(now - 6 * MINUTE_MS),
            HumanPauseChoice::Minutes(5)
        ));
        assert!(is_human_pause_active(
            now,
            Some(now - 4 * MINUTE_MS),
            HumanPauseChoice::Minutes(5)
        ));
        assert!(is_human_pause_active(
            now,
            Some(now - 100 * MINUTE_MS),
            HumanPauseChoice::Manual
        ));
        assert!(!is_human_pause_active(
            now,
            Some(now),
            HumanPauseChoice::Off
        ));
    }

    #[test]
    fn reply_schedule_matches_rulings() {
        let first = 1_000_000;
        let last = first + 5_000;
        assert_eq!(
            next_auto_reply_due_at(SupportReplyTiming::Immediate, first, Some(last)),
            last
        );
        assert_eq!(
            next_auto_reply_due_at(SupportReplyTiming::Silent8, first, Some(last)),
            last + 8_000
        );
        // Cap at 60 s from the first unanswered message.
        assert_eq!(
            next_auto_reply_due_at(SupportReplyTiming::Silent20, first, Some(first + 55_000)),
            first + SILENT_REPLY_CAP_MS
        );
        assert_eq!(
            next_auto_reply_due_at(SupportReplyTiming::Fixed30, first, Some(last)),
            first + FIXED_REPLY_DELAY_MS
        );
        assert!(is_auto_reply_due(first, first));
        assert!(!is_auto_reply_due(first - 1, first));
    }
}
