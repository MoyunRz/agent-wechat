//! Per-account JSON documents for the AI support workbench and automation.
//!
//! The browser frontend keeps these documents in `localStorage`; the native
//! desktop keeps the same shapes as small JSON files under the app's local data
//! directory (`gpui-support/<sanitized-account>/<document>.json`). Every write
//! is a read-merge-write of one document under a process-wide lock, mirroring
//! the frontend's "read latest, merge only the requested fields, write back"
//! behaviour so the UI and background automation never drop each other's data.

use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

const SUPPORT_DIR: &str = "gpui-support";

pub(crate) const STATE_FILE: &str = "state.json";
pub(crate) const RULES_FILE: &str = "rules.json";
pub(crate) const RECORDS_FILE: &str = "records.json";
pub(crate) const LEADS_FILE: &str = "leads.json";
pub(crate) const HUMAN_AT_FILE: &str = "human-at.json";
pub(crate) const SENT_LEDGER_FILE: &str = "sent-ledger.json";
pub(crate) const GROUP_AUTO_FILE: &str = "group-auto.json";

/// Shared, cheaply cloneable handle to the per-account support documents.
#[derive(Clone)]
pub struct SupportStore {
    inner: Arc<StoreInner>,
}

struct StoreInner {
    root: PathBuf,
    lock: Mutex<()>,
}

impl Default for SupportStore {
    fn default() -> Self {
        Self::new()
    }
}

impl SupportStore {
    /// Store under the local application data directory.
    pub fn new() -> Self {
        let root = dirs::data_local_dir()
            .map(|base| {
                base.join("io.github.thisnick.agent-wechat")
                    .join(SUPPORT_DIR)
            })
            .unwrap_or_else(|| PathBuf::from(SUPPORT_DIR));
        Self::with_root(root)
    }

    /// Store under an explicit directory; tests use a temporary directory.
    pub fn with_root(root: impl Into<PathBuf>) -> Self {
        Self {
            inner: Arc::new(StoreInner {
                root: root.into(),
                lock: Mutex::new(()),
            }),
        }
    }

    pub fn root(&self) -> &Path {
        &self.inner.root
    }

    fn account_dir(&self, account: &str) -> PathBuf {
        self.inner.root.join(safe_account_name(account))
    }

    fn read_unlocked(&self, account: &str, file: &str) -> String {
        if account.is_empty() {
            return String::new();
        }
        fs::read_to_string(self.account_dir(account).join(file)).unwrap_or_default()
    }

    fn write_unlocked(&self, account: &str, file: &str, raw: &str) {
        if account.is_empty() {
            return;
        }
        let dir = self.account_dir(account);
        if fs::create_dir_all(&dir).is_err() {
            return;
        }
        let _ = fs::write(dir.join(file), raw);
    }

    fn remove_unlocked(&self, account: &str, file: &str) {
        if account.is_empty() {
            return;
        }
        let _ = fs::remove_file(self.account_dir(account).join(file));
    }

    /// Reads one document's raw text. Missing or unreadable files yield `""`.
    pub(crate) fn read_raw(&self, account: &str, file: &str) -> String {
        let _guard = self
            .inner
            .lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        self.read_unlocked(account, file)
    }

    /// Like [`Self::transact`], but keeps the previous file when `next` is empty.
    pub(crate) fn transact_keep<T>(
        &self,
        account: &str,
        file: &str,
        f: impl FnOnce(&str) -> (Option<String>, T),
    ) -> T {
        let _guard = self
            .inner
            .lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let raw = self.read_unlocked(account, file);
        let (next, output) = f(&raw);
        if let Some(next) = next {
            self.write_unlocked(account, file, &next);
        }
        output
    }

    pub(crate) fn remove_doc(&self, account: &str, file: &str) {
        let _guard = self
            .inner
            .lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        self.remove_unlocked(account, file);
    }
}

/// Filesystem-safe account directory name: ASCII alphanumerics and `-_` stay,
/// any other byte becomes `_XX`. Matches the AI chat store's naming.
pub fn safe_account_name(account: &str) -> String {
    let mut out = String::new();
    for byte in account.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("_{byte:02x}"));
        }
    }
    if out.is_empty() {
        "default".into()
    } else {
        out
    }
}

/// Milliseconds since the Unix epoch from the system clock.
pub fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

/// Parses an RFC 3339 timestamp into epoch milliseconds, like `Date.parse`.
/// Both `Z` and explicit offsets are accepted; fractional seconds are kept.
pub fn parse_rfc3339_millis(value: &str) -> Option<i64> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parsed =
        time::OffsetDateTime::parse(trimmed, &time::format_description::well_known::Rfc3339)
            .ok()?;
    Some((parsed.unix_timestamp_nanos() / 1_000_000) as i64)
}

/// Local wall-clock `(year, month, day, hour, minute)` for an epoch stamp.
pub fn local_clock(epoch_ms: i64) -> (i32, u8, u8, u8, u8) {
    let seconds = epoch_ms.div_euclid(1000);
    let nanos = epoch_ms.rem_euclid(1000) as i32 * 1_000_000;
    let utc = time::OffsetDateTime::from_unix_timestamp_nanos(
        i128::from(seconds) * 1_000_000_000 + i128::from(nanos),
    )
    .unwrap_or(time::OffsetDateTime::UNIX_EPOCH);
    let local = time::UtcOffset::current_local_offset()
        .map(|offset| utc.to_offset(offset))
        .unwrap_or(utc);
    (
        local.year(),
        u8::from(local.month()),
        local.day(),
        local.hour(),
        local.minute(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_account_name_escapes_non_ascii_and_separators() {
        assert_eq!(safe_account_name("acct-1_A"), "acct-1_A");
        assert_eq!(safe_account_name("a/b"), "a_2fb");
        assert_eq!(safe_account_name(""), "default");
    }

    #[test]
    fn parses_rfc3339_offsets() {
        assert_eq!(parse_rfc3339_millis("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_rfc3339_millis("1970-01-01T00:00:01.500Z"), Some(1500));
        assert_eq!(parse_rfc3339_millis("not a date"), None);
    }
}
