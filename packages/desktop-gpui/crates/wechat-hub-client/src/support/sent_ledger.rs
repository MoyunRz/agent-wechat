//! Independent send ledger for automatic takeover (`sent-ledger.json`).
//!
//! The four frequency layers of `check_frequency` (A10/A11/C8/C9) need one
//! timestamp array per scope. The 200-entry audit ring in `records.rs` cannot
//! serve that: it drops entries past 200 and dedupes by key. This is the
//! frequency ledger; the records store stays the display log.
//!
//! Stored document, mirroring the frontend `wx-support-sent-*`:
//! ```json
//! { "version": 1,
//!   "threads": { "<threadId>": [epochMs, ...] },
//!   "customers": { "<customerWxid>": [epochMs, ...] },
//!   "groups": { "<@chatroomId>": [epochMs, ...] },
//!   "accountGroups": [epochMs, ...],
//!   "account": [epochMs, ...],
//!   "friendAccepts": [epochMs, ...] }
//! ```
//! Writing is the automatic chain's exclusive duty: exactly one entry per
//! intent whose poll reached the terminal `accepted` state.

use super::store::{SENT_LEDGER_FILE, SupportStore};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// Timestamps older than this are outside every window the rule matrix offers.
pub const SENT_LEDGER_RETENTION_MS: i64 = 24 * 60 * 60 * 1000;
/// Oldest entries are dropped from the head once one bucket holds this many.
pub const SENT_BUCKET_LIMIT: usize = 500;
/// Ceiling for the whole document.
pub const SENT_DOCUMENT_LIMIT: usize = 5000;
pub const SENT_LEDGER_VERSION: u32 = 1;

pub type StampBuckets = BTreeMap<String, Vec<i64>>;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SentLedgerDocument {
    #[serde(default = "ledger_version")]
    pub version: u32,
    #[serde(default)]
    pub threads: StampBuckets,
    #[serde(default)]
    pub customers: StampBuckets,
    #[serde(default)]
    pub groups: StampBuckets,
    #[serde(default)]
    pub account_groups: Vec<i64>,
    #[serde(default)]
    pub account: Vec<i64>,
    #[serde(default)]
    pub friend_accepts: Vec<i64>,
}

fn ledger_version() -> u32 {
    SENT_LEDGER_VERSION
}

impl Default for SentLedgerDocument {
    fn default() -> Self {
        Self {
            version: SENT_LEDGER_VERSION,
            threads: StampBuckets::new(),
            customers: StampBuckets::new(),
            groups: StampBuckets::new(),
            account_groups: Vec::new(),
            account: Vec::new(),
            friend_accepts: Vec::new(),
        }
    }
}

/// The four arrays `check_frequency` takes, in that module's parameter order.
#[derive(Clone, Debug, Default)]
pub struct SentScopes {
    pub thread_sent_at: Vec<i64>,
    pub customer_sent_at: Vec<i64>,
    pub group_sent_at: Vec<i64>,
    /// Group sends only, account-wide (C9); a direct send never appears here.
    pub account_sent_at: Vec<i64>,
}

fn stamp_list(value: Option<&Value>) -> Vec<i64> {
    let Some(items) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out: Vec<i64> = items
        .iter()
        .filter_map(|item| {
            item.as_f64()
                .filter(|number| number.is_finite())
                .map(|number| number.floor() as i64)
        })
        .collect();
    out.sort_unstable();
    out
}

fn stamp_buckets(value: Option<&Value>) -> StampBuckets {
    let Some(map) = value.and_then(Value::as_object) else {
        return StampBuckets::new();
    };
    let mut out = StampBuckets::new();
    for (key, value) in map {
        if key.is_empty() {
            continue;
        }
        let stamps = stamp_list(Some(value));
        if !stamps.is_empty() {
            out.insert(key.clone(), stamps);
        }
    }
    out
}

fn union_stamps(buckets: &StampBuckets) -> Vec<i64> {
    let mut all: Vec<i64> = buckets.values().flatten().copied().collect();
    all.sort_unstable();
    all
}

fn normalize_ledger(raw: Option<&Value>) -> SentLedgerDocument {
    let Some(source) = raw.filter(|item| item.is_object()) else {
        return SentLedgerDocument::default();
    };
    if source.get("version").and_then(Value::as_u64) != Some(u64::from(SENT_LEDGER_VERSION)) {
        return SentLedgerDocument::default();
    }
    let groups = stamp_buckets(source.get("groups"));
    let account_groups = match source.get("accountGroups").and_then(Value::as_array) {
        Some(_) => stamp_list(source.get("accountGroups")),
        None => stamp_list(Some(
            &serde_json::to_value(union_stamps(&groups)).unwrap_or(Value::Null),
        )),
    };
    SentLedgerDocument {
        version: SENT_LEDGER_VERSION,
        threads: stamp_buckets(source.get("threads")),
        customers: stamp_buckets(source.get("customers")),
        groups,
        account_groups,
        account: stamp_list(source.get("account")),
        friend_accepts: stamp_list(source.get("friendAccepts")),
    }
}

fn trim_ledger(ledger: &SentLedgerDocument, now: i64) -> SentLedgerDocument {
    let keep = |list: &[i64]| -> Vec<i64> {
        list.iter()
            .copied()
            .filter(|stamp| now - stamp < SENT_LEDGER_RETENTION_MS)
            .collect()
    };
    let trim_buckets = |buckets: &StampBuckets| -> StampBuckets {
        let mut out = StampBuckets::new();
        for (key, list) in buckets {
            let kept = keep(list);
            if !kept.is_empty() {
                out.insert(key.clone(), kept);
            }
        }
        out
    };
    SentLedgerDocument {
        version: SENT_LEDGER_VERSION,
        threads: trim_buckets(&ledger.threads),
        customers: trim_buckets(&ledger.customers),
        groups: trim_buckets(&ledger.groups),
        account_groups: keep(&ledger.account_groups),
        account: keep(&ledger.account),
        friend_accepts: keep(&ledger.friend_accepts),
    }
}

fn count_stamps(ledger: &SentLedgerDocument) -> usize {
    let mut total =
        ledger.account.len() + ledger.account_groups.len() + ledger.friend_accepts.len();
    for buckets in [&ledger.threads, &ledger.customers, &ledger.groups] {
        for list in buckets.values() {
            total += list.len();
        }
    }
    total
}

fn cap_bucket(list: &[i64]) -> Vec<i64> {
    if list.len() > SENT_BUCKET_LIMIT {
        list[list.len() - SENT_BUCKET_LIMIT..].to_vec()
    } else {
        list.to_vec()
    }
}

fn cap_buckets(buckets: &StampBuckets) -> StampBuckets {
    let mut out = StampBuckets::new();
    for (key, list) in buckets {
        let capped = cap_bucket(list);
        if !capped.is_empty() {
            out.insert(key.clone(), capped);
        }
    }
    out
}

/// Capacity handling never loses the entry just written: the newest survive,
/// eviction takes from the oldest end only.
fn cap_ledger(mut ledger: SentLedgerDocument) -> SentLedgerDocument {
    ledger.threads = cap_buckets(&ledger.threads);
    ledger.customers = cap_buckets(&ledger.customers);
    ledger.groups = cap_buckets(&ledger.groups);
    ledger.account_groups = cap_bucket(&ledger.account_groups);
    ledger.account = cap_bucket(&ledger.account);
    ledger.friend_accepts = cap_bucket(&ledger.friend_accepts);

    let mut overflow = count_stamps(&ledger).saturating_sub(SENT_DOCUMENT_LIMIT);
    if overflow == 0 {
        return ledger;
    }
    // Remove globally oldest entries one at a time. Every list is ascending, so
    // the oldest entry present is always at a list head.
    while overflow > 0 {
        // (kind, key, head value); kind 0 threads, 1 customers, 2 groups,
        // 3 account, 4 account_groups, 5 friend_accepts.
        let mut oldest: Option<(u8, Option<String>, i64)> = None;
        let mut consider = |kind: u8, key: Option<String>, head: i64| {
            if oldest.as_ref().is_none_or(|(_, _, value)| head < *value) {
                oldest = Some((kind, key, head));
            }
        };
        for (key, list) in &ledger.threads {
            if let Some(head) = list.first() {
                consider(0, Some(key.clone()), *head);
            }
        }
        for (key, list) in &ledger.customers {
            if let Some(head) = list.first() {
                consider(1, Some(key.clone()), *head);
            }
        }
        for (key, list) in &ledger.groups {
            if let Some(head) = list.first() {
                consider(2, Some(key.clone()), *head);
            }
        }
        if let Some(head) = ledger.account.first() {
            consider(3, None, *head);
        }
        if let Some(head) = ledger.account_groups.first() {
            consider(4, None, *head);
        }
        if let Some(head) = ledger.friend_accepts.first() {
            consider(5, None, *head);
        }
        let Some((kind, key, _)) = oldest else {
            break;
        };
        match kind {
            0 => remove_stamp(&mut ledger.threads, key.as_deref().unwrap_or("")),
            1 => remove_stamp(&mut ledger.customers, key.as_deref().unwrap_or("")),
            2 => remove_stamp(&mut ledger.groups, key.as_deref().unwrap_or("")),
            3 => {
                ledger.account.remove(0);
            }
            4 => {
                ledger.account_groups.remove(0);
            }
            _ => {
                ledger.friend_accepts.remove(0);
            }
        }
        overflow -= 1;
    }
    ledger
}

fn parse_ledger(raw: &str) -> Option<SentLedgerDocument> {
    if raw.is_empty() {
        return None;
    }
    let value: Value = serde_json::from_str(raw).ok()?;
    if value.get("version").and_then(Value::as_u64) == Some(u64::from(SENT_LEDGER_VERSION)) {
        Some(normalize_ledger(Some(&value)))
    } else {
        None
    }
}

fn serialize(ledger: &SentLedgerDocument) -> String {
    serde_json::to_string(ledger).unwrap_or_default()
}

/// Read the account's ledger trimmed to the retention window. A missing,
/// unreadable or malformed value yields an empty ledger and repairs the file.
pub fn load_sent_ledger(store: &SupportStore, account: &str, now: i64) -> SentLedgerDocument {
    let raw = store.read_raw(account, SENT_LEDGER_FILE);
    if raw.is_empty() {
        return SentLedgerDocument::default();
    }
    match parse_ledger(&raw) {
        Some(parsed) => trim_ledger(&parsed, now),
        None => {
            store.transact_keep(account, SENT_LEDGER_FILE, |_| {
                (Some(serialize(&SentLedgerDocument::default())), ())
            });
            SentLedgerDocument::default()
        }
    }
}

fn append_stamp(buckets: &mut StampBuckets, key: &str, at: i64) {
    let list = buckets.entry(key.to_owned()).or_default();
    list.push(at);
    list.sort_unstable();
}

fn remove_stamp(buckets: &mut StampBuckets, key: &str) {
    if let Some(list) = buckets.get_mut(key) {
        list.sort_unstable();
        if !list.is_empty() {
            list.remove(0);
        }
        if list.is_empty() {
            buckets.remove(key);
        }
    }
}

/// Record one accepted automatic send. The timestamp is appended to every
/// scope that contains it; `account_groups` takes only group sends.
pub fn record_send(
    store: &SupportStore,
    account: &str,
    thread_id: &str,
    customer_wxid: Option<&str>,
    group_id: Option<&str>,
    at: Option<i64>,
    now: i64,
) {
    if account.is_empty() || thread_id.is_empty() {
        return;
    }
    let stamp = at.unwrap_or(now);
    store.transact_keep(account, SENT_LEDGER_FILE, |raw| {
        let base = parse_ledger(raw).unwrap_or_default();
        let mut ledger = trim_ledger(&base, now);
        let customer = customer_wxid.map(str::trim).unwrap_or("");
        let group = group_id.map(str::trim).unwrap_or("");
        append_stamp(&mut ledger.threads, thread_id, stamp);
        if !customer.is_empty() {
            append_stamp(&mut ledger.customers, customer, stamp);
        }
        if !group.is_empty() {
            append_stamp(&mut ledger.groups, group, stamp);
            ledger.account_groups.push(stamp);
            ledger.account_groups.sort_unstable();
        }
        ledger.account.push(stamp);
        ledger.account.sort_unstable();
        ledger.version = SENT_LEDGER_VERSION;
        (Some(serialize(&cap_ledger(ledger))), ())
    });
}

/// Record one accepted automatic friend accept (B6/B7). Separate dimension:
/// never touches the four reply-frequency arrays or the account send buckets.
pub fn record_friend_accept(store: &SupportStore, account: &str, at: Option<i64>, now: i64) {
    if account.is_empty() {
        return;
    }
    let stamp = at.unwrap_or(now);
    store.transact_keep(account, SENT_LEDGER_FILE, |raw| {
        let base = parse_ledger(raw).unwrap_or_default();
        let mut ledger = trim_ledger(&base, now);
        ledger.friend_accepts.push(stamp);
        ledger.friend_accepts.sort_unstable();
        ledger.version = SENT_LEDGER_VERSION;
        (Some(serialize(&cap_ledger(ledger))), ())
    });
}

/// The four arrays `check_frequency` expects, scoped to one send target.
pub fn sent_scopes(
    store: &SupportStore,
    account: &str,
    thread_id: &str,
    customer_wxid: Option<&str>,
    group_id: Option<&str>,
    now: i64,
) -> SentScopes {
    let ledger = load_sent_ledger(store, account, now);
    let customer = customer_wxid.map(str::trim).unwrap_or("");
    let group = group_id.map(str::trim).unwrap_or("");
    SentScopes {
        thread_sent_at: if thread_id.is_empty() {
            Vec::new()
        } else {
            ledger.threads.get(thread_id).cloned().unwrap_or_default()
        },
        customer_sent_at: if customer.is_empty() {
            Vec::new()
        } else {
            ledger.customers.get(customer).cloned().unwrap_or_default()
        },
        group_sent_at: if group.is_empty() {
            Vec::new()
        } else {
            ledger.groups.get(group).cloned().unwrap_or_default()
        },
        account_sent_at: ledger.account_groups.clone(),
    }
}

/// Forget an account's ledger.
pub fn clear_sent_ledger(store: &SupportStore, account: &str) {
    store.remove_doc(account, SENT_LEDGER_FILE);
}

/// Test/utility hook used by the cap logic: drop one oldest head from a bucket.
#[allow(dead_code)]
fn drop_oldest(buckets: &mut StampBuckets, key: &str) {
    remove_stamp(buckets, key);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (SupportStore, tempfile::TempDir) {
        let dir = tempfile::tempdir().expect("tempdir");
        (SupportStore::with_root(dir.path()), dir)
    }

    #[test]
    fn direct_send_fills_thread_customer_and_account_only() {
        let (store, _dir) = store();
        record_send(
            &store,
            "a",
            "thread1",
            Some("thread1"),
            None,
            Some(1000),
            5000,
        );
        let scopes = sent_scopes(&store, "a", "thread1", Some("thread1"), None, 5000);
        assert_eq!(scopes.thread_sent_at, vec![1000]);
        assert_eq!(scopes.customer_sent_at, vec![1000]);
        assert!(scopes.group_sent_at.is_empty());
        assert!(scopes.account_sent_at.is_empty());
        let ledger = load_sent_ledger(&store, "a", 5000);
        assert_eq!(ledger.account, vec![1000]);
    }

    #[test]
    fn group_send_does_not_spend_customer_or_thread_buckets() {
        let (store, _dir) = store();
        record_send(
            &store,
            "a",
            "room@chatroom",
            None,
            Some("room@chatroom"),
            Some(2000),
            5000,
        );
        let scopes = sent_scopes(
            &store,
            "a",
            "room@chatroom",
            None,
            Some("room@chatroom"),
            5000,
        );
        assert_eq!(scopes.group_sent_at, vec![2000]);
        assert_eq!(scopes.account_sent_at, vec![2000]);
        assert!(scopes.customer_sent_at.is_empty());
        let ledger = load_sent_ledger(&store, "a", 5000);
        assert_eq!(ledger.account_groups, vec![2000]);
    }

    #[test]
    fn friend_accept_keeps_its_own_dimension() {
        let (store, _dir) = store();
        record_friend_accept(&store, "a", Some(3000), 5000);
        let ledger = load_sent_ledger(&store, "a", 5000);
        assert_eq!(ledger.friend_accepts, vec![3000]);
        assert!(ledger.account.is_empty());
        assert!(ledger.account_groups.is_empty());
    }

    #[test]
    fn retention_trims_entries_24h_old() {
        let (store, _dir) = store();
        let now = SENT_LEDGER_RETENTION_MS + 10_000;
        record_send(&store, "a", "t", Some("t"), None, Some(10_000), now);
        // Exactly 24h old is already outside the open window.
        record_send(&store, "a", "t", Some("t"), None, Some(10_000), now);
        let first = load_sent_ledger(&store, "a", now);
        assert!(first.threads.get("t").is_none_or(|list| list.len() <= 1));
        // Fresh stamp survives.
        record_send(&store, "a", "t", Some("t"), None, Some(now), now);
        let scopes = sent_scopes(&store, "a", "t", Some("t"), None, now);
        assert!(scopes.thread_sent_at.contains(&now));
    }

    #[test]
    fn corrupt_document_reads_empty_and_repairs() {
        let (store, _dir) = store();
        std::fs::create_dir_all(store.root().join("a")).unwrap();
        std::fs::write(store.root().join("a").join(SENT_LEDGER_FILE), "oops").unwrap();
        let ledger = load_sent_ledger(&store, "a", 1000);
        assert!(ledger.account.is_empty());
        let raw = std::fs::read_to_string(store.root().join("a").join(SENT_LEDGER_FILE)).unwrap();
        assert!(raw.contains("\"version\":1"));
    }
}
