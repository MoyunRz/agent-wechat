//! Automatic-action records: the local audit log for automatic support actions.
//!
//! Stored document (`records.json`, mirrors the frontend `wx-support-records-*`):
//! `{ "version": 1, "records": [AutoRecord, ...] }`, newest first, capped at
//! 200 entries. Records hold canonical ASCII codes only; the UI translates.
//! The store is independent of the rules document on purpose: it never reads
//! rules or account state; callers pass every decision in.

use super::store::{RECORDS_FILE, SupportStore, now_millis};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Hard ring cap: the newest 200 records survive.
pub const AUTO_RECORD_LIMIT: usize = 200;

pub const AUTO_RECORD_TYPES: [&str; 4] = [
    "auto_reply",
    "friend_request",
    "group_reply",
    "lead_analysis",
];

pub const AUTO_RECORD_RESULTS: [&str; 4] = ["success", "skipped", "failed", "paused"];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoRecord {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub at: i64,
    #[serde(rename = "type", default)]
    pub kind: String,
    #[serde(default)]
    pub object_id: Option<String>,
    #[serde(default)]
    pub object_name: String,
    #[serde(default)]
    pub action: String,
    #[serde(default)]
    pub result: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dedupe_key: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct PauseSkipGate {
    pub master_enabled: bool,
    pub ever_enabled: bool,
    pub saved_auto_switch_enabled: bool,
}

#[derive(Clone, Debug)]
pub struct PauseSkipInput {
    pub at: Option<i64>,
    pub kind: String,
    pub thread_id: String,
    pub thread_name: String,
    pub message_id: String,
    pub gate: PauseSkipGate,
}

#[derive(Clone, Debug)]
pub struct ActionRecordInput {
    pub master_enabled: bool,
    pub record: ActionRecordFields,
}

#[derive(Clone, Debug, Default)]
pub struct ActionRecordFields {
    pub at: Option<i64>,
    pub kind: String,
    pub object_id: Option<String>,
    pub object_name: String,
    pub action: String,
    pub result: String,
    pub reason: String,
    pub dedupe_key: Option<String>,
}

pub const PAUSE_SKIP_ACTION: &str = "pause_skip";
pub const MASTER_PAUSED_REASON: &str = "master_paused";
pub const PAUSE_SKIP_DEDUPE_PREFIX: &str = "pause-skip:";

/// Dedupe key that ties a pause-skip record to one incoming message.
pub fn pause_skip_dedupe_key(message_id: &str) -> String {
    format!("{PAUSE_SKIP_DEDUPE_PREFIX}{message_id}")
}

/// Ruling 1 gate: the paused state produces exactly this one record kind, and
/// no pause-skip is written while the master switch is on.
pub fn should_record_pause_skip(gate: &PauseSkipGate) -> bool {
    !gate.master_enabled && (gate.ever_enabled || gate.saved_auto_switch_enabled)
}

fn normalize_record(value: &Value) -> Option<AutoRecord> {
    if !value.is_object() {
        return None;
    }
    let kind = value.get("type").and_then(Value::as_str)?;
    let result = value.get("result").and_then(Value::as_str)?;
    if !AUTO_RECORD_TYPES.contains(&kind) || !AUTO_RECORD_RESULTS.contains(&result) {
        return None;
    }
    let text = |key: &str| {
        value
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned()
    };
    let object_id = value
        .get("objectId")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .map(str::to_owned);
    let dedupe_key = value
        .get("dedupeKey")
        .and_then(Value::as_str)
        .filter(|key| !key.is_empty())
        .map(str::to_owned);
    Some(AutoRecord {
        id: text("id"),
        at: value
            .get("at")
            .and_then(Value::as_f64)
            .filter(|number| number.is_finite())
            .map(|number| number.floor() as i64)
            .unwrap_or(0),
        kind: kind.to_owned(),
        object_id,
        object_name: text("objectName"),
        action: text("action"),
        result: result.to_owned(),
        reason: text("reason"),
        dedupe_key,
    })
}

fn parse_records(raw: &str) -> Vec<AutoRecord> {
    if raw.is_empty() {
        return Vec::new();
    }
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(raw) else {
        return Vec::new();
    };
    if map.get("version").and_then(Value::as_u64) != Some(1) {
        return Vec::new();
    }
    let Some(items) = map.get("records").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut records = Vec::new();
    for item in items {
        if let Some(record) = normalize_record(item) {
            records.push(record);
        }
        if records.len() >= AUTO_RECORD_LIMIT {
            break;
        }
    }
    records
}

fn serialize_records(records: &[AutoRecord]) -> String {
    serde_json::to_string(&serde_json::json!({ "version": 1, "records": records }))
        .unwrap_or_default()
}

fn has_dedupe_key(records: &[AutoRecord], dedupe_key: Option<&str>) -> bool {
    let Some(key) = dedupe_key.filter(|key| !key.is_empty()) else {
        return false;
    };
    records
        .iter()
        .any(|record| record.dedupe_key.as_deref() == Some(key))
}

fn unique_id(records: &[AutoRecord], at: i64, counter: &mut u64) -> String {
    loop {
        *counter = counter.wrapping_add(1);
        let candidate = format!("r-{at}-{}", *counter);
        if !records.iter().any(|record| record.id == candidate) {
            return candidate;
        }
    }
}

/// Newest first, at most [`AUTO_RECORD_LIMIT`] entries.
pub fn load_auto_records(store: &SupportStore, account: &str) -> Vec<AutoRecord> {
    parse_records(&store.read_raw(account, RECORDS_FILE))
}

/// True when the account has at least one readable record.
pub fn has_stored_auto_records(store: &SupportStore, account: &str) -> bool {
    !load_auto_records(store, account).is_empty()
}

/// Record one incoming item that arrived while the master switch was off.
/// Returns `None` when the gate refuses or when the same message id was already
/// recorded, so a replayed event never writes the skip twice.
pub fn append_pause_skip(
    store: &SupportStore,
    account: &str,
    input: PauseSkipInput,
) -> Option<AutoRecord> {
    if account.is_empty() || !should_record_pause_skip(&input.gate) {
        return None;
    }
    let mut counter = 0u64;
    store.transact_keep(account, RECORDS_FILE, |raw| {
        let records = parse_records(raw);
        let at = input
            .at
            .filter(|value| *value > 0)
            .unwrap_or_else(now_millis);
        let dedupe_key = if input.message_id.is_empty() {
            None
        } else {
            Some(pause_skip_dedupe_key(&input.message_id))
        };
        if has_dedupe_key(&records, dedupe_key.as_deref()) {
            return (None, None);
        }
        let record = AutoRecord {
            id: unique_id(&records, at, &mut counter),
            at,
            kind: input.kind.clone(),
            object_id: if input.thread_id.is_empty() {
                None
            } else {
                Some(input.thread_id.clone())
            },
            object_name: input.thread_name.clone(),
            action: PAUSE_SKIP_ACTION.into(),
            result: "paused".into(),
            reason: MASTER_PAUSED_REASON.into(),
            dedupe_key,
        };
        let mut next = Vec::with_capacity(records.len() + 1);
        next.push(record.clone());
        next.extend(records.into_iter().take(AUTO_RECORD_LIMIT - 1));
        (Some(serialize_records(&next)), Some(record))
    })
}

/// Record an action that actually ran (success, skipped or failed). The master
/// switch is re-checked here so a caller that forgot the guard cannot add
/// action records while automatic takeover is off; a record whose `dedupeKey`
/// is already stored is dropped.
pub fn append_action_record(
    store: &SupportStore,
    account: &str,
    input: ActionRecordInput,
) -> Option<AutoRecord> {
    if account.is_empty() || !input.master_enabled {
        return None;
    }
    let fields = input.record;
    if !AUTO_RECORD_TYPES.contains(&fields.kind.as_str())
        || !AUTO_RECORD_RESULTS.contains(&fields.result.as_str())
        || fields.result == "paused"
    {
        return None;
    }
    let mut counter = 0u64;
    store.transact_keep(account, RECORDS_FILE, |raw| {
        let records = parse_records(raw);
        if has_dedupe_key(&records, fields.dedupe_key.as_deref()) {
            return (None, None);
        }
        let at = fields.at.unwrap_or_else(now_millis);
        let record = AutoRecord {
            id: unique_id(&records, at, &mut counter),
            at,
            kind: fields.kind.clone(),
            object_id: fields.object_id.clone().filter(|id| !id.is_empty()),
            object_name: fields.object_name.clone(),
            action: fields.action.clone(),
            result: fields.result.clone(),
            reason: fields.reason.clone(),
            dedupe_key: fields.dedupe_key.clone().filter(|key| !key.is_empty()),
        };
        let mut next = Vec::with_capacity(records.len() + 1);
        next.push(record.clone());
        next.extend(records.into_iter().take(AUTO_RECORD_LIMIT - 1));
        (Some(serialize_records(&next)), Some(record))
    })
}

/// Drop the account's stored records (the UI owns the confirmation).
pub fn clear_auto_records(store: &SupportStore, account: &str) {
    store.remove_doc(account, RECORDS_FILE);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (SupportStore, tempfile::TempDir) {
        let dir = tempfile::tempdir().expect("tempdir");
        (SupportStore::with_root(dir.path()), dir)
    }

    #[test]
    fn pause_skip_gate_boundaries() {
        let (store, _dir) = store();
        let fresh = PauseSkipGate {
            master_enabled: false,
            ever_enabled: false,
            saved_auto_switch_enabled: false,
        };
        assert!(
            append_pause_skip(
                &store,
                "a",
                PauseSkipInput {
                    at: Some(1),
                    kind: "auto_reply".into(),
                    thread_id: "t".into(),
                    thread_name: "T".into(),
                    message_id: "m1".into(),
                    gate: fresh.clone(),
                }
            )
            .is_none()
        );
        let saved = PauseSkipGate {
            master_enabled: false,
            ever_enabled: true,
            saved_auto_switch_enabled: false,
        };
        let record = append_pause_skip(
            &store,
            "a",
            PauseSkipInput {
                at: Some(1),
                kind: "auto_reply".into(),
                thread_id: "t".into(),
                thread_name: "T".into(),
                message_id: "m1".into(),
                gate: saved,
            },
        )
        .expect("record");
        assert_eq!(record.action, "pause_skip");
        assert_eq!(record.result, "paused");
        assert_eq!(record.reason, "master_paused");
        // Replay of the same message id writes nothing.
        assert!(
            append_pause_skip(
                &store,
                "a",
                PauseSkipInput {
                    at: Some(2),
                    kind: "auto_reply".into(),
                    thread_id: "t".into(),
                    thread_name: "T".into(),
                    message_id: "m1".into(),
                    gate: PauseSkipGate {
                        master_enabled: false,
                        ever_enabled: true,
                        saved_auto_switch_enabled: false,
                    },
                }
            )
            .is_none()
        );
        assert_eq!(load_auto_records(&store, "a").len(), 1);
    }

    #[test]
    fn action_record_requires_master_and_canonical_codes() {
        let (store, _dir) = store();
        let fields = ActionRecordFields {
            at: Some(10),
            kind: "auto_reply".into(),
            object_id: Some("t1".into()),
            object_name: "T".into(),
            action: "auto_send".into(),
            result: "success".into(),
            reason: "sent".into(),
            dedupe_key: None,
        };
        assert!(
            append_action_record(
                &store,
                "a",
                ActionRecordInput {
                    master_enabled: false,
                    record: fields.clone(),
                }
            )
            .is_none()
        );
        let record = append_action_record(
            &store,
            "a",
            ActionRecordInput {
                master_enabled: true,
                record: fields.clone(),
            },
        )
        .expect("record");
        assert_eq!(record.id, "r-10-1");
        let mut bad = fields.clone();
        bad.kind = "unknown".into();
        assert!(
            append_action_record(
                &store,
                "a",
                ActionRecordInput {
                    master_enabled: true,
                    record: bad,
                }
            )
            .is_none()
        );
        let mut paused = fields.clone();
        paused.result = "paused".into();
        assert!(
            append_action_record(
                &store,
                "a",
                ActionRecordInput {
                    master_enabled: true,
                    record: paused,
                }
            )
            .is_none()
        );
    }

    #[test]
    fn dedupe_key_drops_repeated_outcome_and_ring_caps_at_200() {
        let (store, _dir) = store();
        let make = |at: i64, key: Option<&str>| ActionRecordInput {
            master_enabled: true,
            record: ActionRecordFields {
                at: Some(at),
                kind: "auto_reply".into(),
                object_id: None,
                object_name: String::new(),
                action: "auto_send".into(),
                result: "success".into(),
                reason: "sent".into(),
                dedupe_key: key.map(str::to_owned),
            },
        };
        assert!(append_action_record(&store, "a", make(1, Some("k1"))).is_some());
        assert!(append_action_record(&store, "a", make(2, Some("k1"))).is_none());
        for index in 0..250 {
            append_action_record(&store, "a", make(index + 10, None));
        }
        let records = load_auto_records(&store, "a");
        assert_eq!(records.len(), AUTO_RECORD_LIMIT);
        assert_eq!(records[0].at, 259);
    }

    #[test]
    fn corrupt_or_wrong_version_reads_empty() {
        let (store, _dir) = store();
        std::fs::create_dir_all(store.root().join("a")).unwrap();
        std::fs::write(store.root().join("a").join(RECORDS_FILE), "not json").unwrap();
        assert!(load_auto_records(&store, "a").is_empty());
        std::fs::write(
            store.root().join("a").join(RECORDS_FILE),
            r#"{"version":2,"records":[{"type":"auto_reply","result":"success"}]}"#,
        )
        .unwrap();
        assert!(load_auto_records(&store, "a").is_empty());
    }

    #[test]
    fn clear_removes_the_document() {
        let (store, _dir) = store();
        append_action_record(
            &store,
            "a",
            ActionRecordInput {
                master_enabled: true,
                record: ActionRecordFields {
                    at: Some(1),
                    kind: "friend_request".into(),
                    result: "skipped".into(),
                    reason: "no_pass_keyword".into(),
                    ..Default::default()
                },
            },
        );
        assert!(has_stored_auto_records(&store, "a"));
        clear_auto_records(&store, "a");
        assert!(!has_stored_auto_records(&store, "a"));
    }
}
