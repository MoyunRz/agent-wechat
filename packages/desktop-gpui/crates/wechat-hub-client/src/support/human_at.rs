//! `lastHumanAt` for the human-priority pause (A12 / C7).
//!
//! Stored document (`human-at.json`, mirrors `wx-support-human-at-*`):
//! `{ version: 1, threads: { threadId: epochMs } }`.
//!
//! Only a message a person sent may write here. The automatic chain never
//! writes — not when it schedules, sends or reaches `accepted`. Local human
//! send paths call [`record_human_message`]; return-to-AI and group hold
//! release call [`clear_human_message`].

use super::store::{HUMAN_AT_FILE, SupportStore, now_millis};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

pub const HUMAN_AT_VERSION: u32 = 1;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HumanAtDocument {
    #[serde(default = "human_at_version")]
    pub version: u32,
    #[serde(default)]
    pub threads: BTreeMap<String, i64>,
}

impl Default for HumanAtDocument {
    fn default() -> Self {
        Self {
            version: HUMAN_AT_VERSION,
            threads: BTreeMap::new(),
        }
    }
}

fn human_at_version() -> u32 {
    HUMAN_AT_VERSION
}

fn normalize_document(raw: Option<&Value>) -> HumanAtDocument {
    let Some(source) = raw.filter(|item| item.is_object()) else {
        return HumanAtDocument::default();
    };
    if source.get("version").and_then(Value::as_u64) != Some(u64::from(HUMAN_AT_VERSION)) {
        return HumanAtDocument::default();
    }
    let mut threads = BTreeMap::new();
    if let Some(map) = source.get("threads").and_then(Value::as_object) {
        for (thread_id, value) in map {
            if thread_id.is_empty() {
                continue;
            }
            if let Some(stamp) = value
                .as_f64()
                .filter(|number| number.is_finite())
                .map(|number| number.floor() as i64)
            {
                threads.insert(thread_id.clone(), stamp);
            }
        }
    }
    HumanAtDocument {
        version: HUMAN_AT_VERSION,
        threads,
    }
}

fn parse_document(raw: &str) -> HumanAtDocument {
    if raw.is_empty() {
        return HumanAtDocument::default();
    }
    match serde_json::from_str::<Value>(raw) {
        Ok(value) => normalize_document(Some(&value)),
        Err(_) => HumanAtDocument::default(),
    }
}

fn serialize(document: &HumanAtDocument) -> String {
    serde_json::to_string(document).unwrap_or_default()
}

/// Read the whole document; unusable bytes read as an empty one.
pub fn load_human_at(store: &SupportStore, account: &str) -> HumanAtDocument {
    parse_document(&store.read_raw(account, HUMAN_AT_FILE))
}

/// The moment a human last spoke in this conversation, or `None`.
pub fn last_human_at(store: &SupportStore, account: &str, thread_id: &str) -> Option<i64> {
    if thread_id.is_empty() {
        return None;
    }
    load_human_at(store, account)
        .threads
        .get(thread_id)
        .copied()
}

/// ONLY HUMAN WRITES MAY CALL THIS. Records that a person spoke; the newest
/// timestamp wins, so a replayed event cannot move the pause backwards.
pub fn record_human_message(
    store: &SupportStore,
    account: &str,
    thread_id: &str,
    at: Option<i64>,
) -> bool {
    if account.is_empty() || thread_id.is_empty() {
        return false;
    }
    let at = at.filter(|value| *value > 0).unwrap_or_else(now_millis);
    if at <= 0 {
        return false;
    }
    store.transact_keep(account, HUMAN_AT_FILE, |raw| {
        let mut document = parse_document(raw);
        if let Some(previous) = document.threads.get(thread_id)
            && *previous >= at
        {
            return (None, false);
        }
        document.threads.insert(thread_id.to_owned(), at);
        (Some(serialize(&document)), true)
    })
}

/// Drop one conversation's human stamp (used when the operator hands a thread
/// back to the AI, the only way out of A12's `manual` pause).
pub fn clear_human_message(store: &SupportStore, account: &str, thread_id: &str) -> bool {
    if account.is_empty() || thread_id.is_empty() {
        return false;
    }
    store.transact_keep(account, HUMAN_AT_FILE, |raw| {
        let mut document = parse_document(raw);
        if document.threads.remove(thread_id).is_none() {
            return (None, false);
        }
        (Some(serialize(&document)), true)
    })
}

/// Forget an account's human stamps.
pub fn clear_all_human_at(store: &SupportStore, account: &str) {
    store.remove_doc(account, HUMAN_AT_FILE);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (SupportStore, tempfile::TempDir) {
        let dir = tempfile::tempdir().expect("tempdir");
        (SupportStore::with_root(dir.path()), dir)
    }

    #[test]
    fn newest_timestamp_wins_and_clear_is_per_thread() {
        let (store, _dir) = store();
        assert_eq!(last_human_at(&store, "a", "t"), None);
        assert!(record_human_message(&store, "a", "t", Some(100)));
        assert_eq!(last_human_at(&store, "a", "t"), Some(100));
        assert!(!record_human_message(&store, "a", "t", Some(50)));
        assert_eq!(last_human_at(&store, "a", "t"), Some(100));
        assert!(record_human_message(&store, "a", "t", Some(200)));
        assert_eq!(last_human_at(&store, "a", "t"), Some(200));
        assert!(record_human_message(&store, "a", "other", Some(120)));
        assert!(clear_human_message(&store, "a", "t"));
        assert_eq!(last_human_at(&store, "a", "t"), None);
        assert_eq!(last_human_at(&store, "a", "other"), Some(120));
        assert!(!clear_human_message(&store, "a", "t"));
    }

    #[test]
    fn corrupt_document_reads_empty() {
        let (store, _dir) = store();
        std::fs::create_dir_all(store.root().join("a")).unwrap();
        std::fs::write(store.root().join("a").join(HUMAN_AT_FILE), "{bad").unwrap();
        assert_eq!(last_human_at(&store, "a", "t"), None);
        std::fs::write(
            store.root().join("a").join(HUMAN_AT_FILE),
            r#"{"version":2,"threads":{"t":5}}"#,
        )
        .unwrap();
        assert_eq!(last_human_at(&store, "a", "t"), None);
    }
}
