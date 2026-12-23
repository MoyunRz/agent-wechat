//! Per-conversation lead cards (PRD 6.5 D1–D7), stored under `leads.json`
//! separately from the rule document. Only canonical ASCII codes are stored;
//! the D5 summary is capped at 80 characters and truncated on save.

use super::store::{LEADS_FILE, SupportStore, now_millis};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

pub const SUPPORT_LEADS_VERSION: u32 = 1;
pub const SUPPORT_LEAD_SUMMARY_MAX_CHARS: usize = 80;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SupportLeadIntent {
    High,
    Medium,
    Low,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SupportLeadBudget {
    NotMentioned,
    Under1000,
    #[serde(rename = "1000_5000")]
    Between1000And5000,
    #[serde(rename = "5000_20000")]
    Between5000And20000,
    Over20000,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SupportLeadNextStep {
    None,
    Quote,
    Materials,
    Call,
    Human,
    FollowUp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SupportLeadStatus {
    New,
    Following,
    Won,
    Invalid,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SupportLead {
    pub intent: SupportLeadIntent,
    #[serde(default)]
    pub categories: Vec<String>,
    pub budget: SupportLeadBudget,
    #[serde(default)]
    pub contact: String,
    #[serde(default)]
    pub summary: String,
    pub next_step: SupportLeadNextStep,
    pub status: SupportLeadStatus,
    #[serde(default)]
    pub updated_at: i64,
}

impl Default for SupportLead {
    fn default() -> Self {
        Self {
            intent: SupportLeadIntent::Unknown,
            categories: Vec::new(),
            budget: SupportLeadBudget::Unknown,
            contact: String::new(),
            summary: String::new(),
            next_step: SupportLeadNextStep::None,
            status: SupportLeadStatus::New,
            updated_at: 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SupportLeadsDocument {
    #[serde(default = "leads_version")]
    pub version: u32,
    #[serde(default)]
    pub updated_at: i64,
    #[serde(default)]
    pub leads: BTreeMap<String, SupportLead>,
}

fn leads_version() -> u32 {
    SUPPORT_LEADS_VERSION
}

impl Default for SupportLeadsDocument {
    fn default() -> Self {
        Self {
            version: SUPPORT_LEADS_VERSION,
            updated_at: 0,
            leads: BTreeMap::new(),
        }
    }
}

/// Counted by code points so one emoji never eats two of the 80 slots.
pub fn truncate_summary(value: &str) -> String {
    let count = value.chars().count();
    if count <= SUPPORT_LEAD_SUMMARY_MAX_CHARS {
        return value.to_owned();
    }
    value.chars().take(SUPPORT_LEAD_SUMMARY_MAX_CHARS).collect()
}

fn normalize_categories(value: Option<&Value>) -> Vec<String> {
    let Some(items) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out: Vec<String> = Vec::new();
    for item in items {
        if let Some(text) = item.as_str() {
            let trimmed = text.trim();
            if !trimmed.is_empty() && !out.iter().any(|existing| existing == trimmed) {
                out.push(trimmed.to_owned());
            }
        }
    }
    out
}

fn normalize_lead(value: Option<&Value>) -> SupportLead {
    let empty = Value::Object(Default::default());
    let source = value.filter(|item| item.is_object()).unwrap_or(&empty);
    let pick_text = |key: &str| {
        source
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned()
    };
    let intent = match source.get("intent").and_then(Value::as_str) {
        Some("high") => SupportLeadIntent::High,
        Some("medium") => SupportLeadIntent::Medium,
        Some("low") => SupportLeadIntent::Low,
        _ => SupportLeadIntent::Unknown,
    };
    let budget = match source.get("budget").and_then(Value::as_str) {
        Some("not_mentioned") => SupportLeadBudget::NotMentioned,
        Some("under_1000") => SupportLeadBudget::Under1000,
        Some("1000_5000") => SupportLeadBudget::Between1000And5000,
        Some("5000_20000") => SupportLeadBudget::Between5000And20000,
        Some("over_20000") => SupportLeadBudget::Over20000,
        _ => SupportLeadBudget::Unknown,
    };
    let next_step = match source.get("nextStep").and_then(Value::as_str) {
        Some("quote") => SupportLeadNextStep::Quote,
        Some("materials") => SupportLeadNextStep::Materials,
        Some("call") => SupportLeadNextStep::Call,
        Some("human") => SupportLeadNextStep::Human,
        Some("follow_up") => SupportLeadNextStep::FollowUp,
        _ => SupportLeadNextStep::None,
    };
    let status = match source.get("status").and_then(Value::as_str) {
        Some("following") => SupportLeadStatus::Following,
        Some("won") => SupportLeadStatus::Won,
        Some("invalid") => SupportLeadStatus::Invalid,
        _ => SupportLeadStatus::New,
    };
    let updated_at = source
        .get("updatedAt")
        .and_then(Value::as_f64)
        .filter(|number| number.is_finite())
        .map(|number| number as i64)
        .unwrap_or(0);
    SupportLead {
        intent,
        categories: normalize_categories(source.get("categories")),
        budget,
        contact: pick_text("contact"),
        summary: truncate_summary(&pick_text("summary")),
        next_step,
        status,
        updated_at,
    }
}

fn normalize_document(raw: Option<&Value>) -> SupportLeadsDocument {
    let Some(source) = raw.filter(|item| item.is_object()) else {
        return SupportLeadsDocument::default();
    };
    if source.get("version").and_then(Value::as_u64) != Some(u64::from(SUPPORT_LEADS_VERSION)) {
        return SupportLeadsDocument::default();
    }
    let mut leads = BTreeMap::new();
    if let Some(map) = source.get("leads").and_then(Value::as_object) {
        for (thread_id, value) in map {
            if thread_id.is_empty() {
                continue;
            }
            leads.insert(thread_id.clone(), normalize_lead(Some(value)));
        }
    }
    SupportLeadsDocument {
        version: SUPPORT_LEADS_VERSION,
        updated_at: source
            .get("updatedAt")
            .and_then(Value::as_f64)
            .filter(|number| number.is_finite())
            .map(|number| number as i64)
            .unwrap_or(0),
        leads,
    }
}

fn parse_document(raw: &str) -> SupportLeadsDocument {
    if raw.is_empty() {
        return SupportLeadsDocument::default();
    }
    match serde_json::from_str::<Value>(raw) {
        Ok(value) => normalize_document(Some(&value)),
        Err(_) => SupportLeadsDocument::default(),
    }
}

fn serialize(document: &SupportLeadsDocument) -> String {
    serde_json::to_string(document).unwrap_or_default()
}

/// Read one conversation's lead card; missing or corrupt data yields defaults.
pub fn load_support_lead(store: &SupportStore, account: &str, thread_id: &str) -> SupportLead {
    if thread_id.is_empty() {
        return SupportLead::default();
    }
    parse_document(&store.read_raw(account, LEADS_FILE))
        .leads
        .get(thread_id)
        .cloned()
        .unwrap_or_default()
}

/// Merge a patch into the latest stored card and persist it. The D5 summary is
/// truncated to 80 characters here; `updated_at` defaults to now unless pinned.
pub fn save_support_lead(
    store: &SupportStore,
    account: &str,
    thread_id: &str,
    patch: LeadPatch,
) -> SupportLead {
    if thread_id.is_empty() {
        return SupportLead::default();
    }
    store.transact_keep(account, LEADS_FILE, |raw| {
        let mut document = parse_document(raw);
        let base = document.leads.get(thread_id).cloned().unwrap_or_default();
        let pinned = patch.updated_at.is_some();
        let mut merged = SupportLead {
            intent: patch.intent.unwrap_or(base.intent),
            categories: patch.categories.unwrap_or(base.categories),
            budget: patch.budget.unwrap_or(base.budget),
            contact: patch.contact.unwrap_or(base.contact),
            summary: patch.summary.unwrap_or(base.summary),
            next_step: patch.next_step.unwrap_or(base.next_step),
            status: patch.status.unwrap_or(base.status),
            updated_at: patch.updated_at.unwrap_or(base.updated_at),
        };
        if !pinned {
            merged.updated_at = now_millis();
        }
        // Normalize through one canonical round trip.
        let lead = normalize_lead(Some(&serde_json::to_value(&merged).unwrap_or(Value::Null)));
        document.leads.insert(thread_id.to_owned(), lead.clone());
        document.version = SUPPORT_LEADS_VERSION;
        document.updated_at = now_millis();
        (Some(serialize(&document)), lead)
    })
}

#[derive(Clone, Debug, Default)]
pub struct LeadPatch {
    pub intent: Option<SupportLeadIntent>,
    pub categories: Option<Vec<String>>,
    pub budget: Option<SupportLeadBudget>,
    pub contact: Option<String>,
    pub summary: Option<String>,
    pub next_step: Option<SupportLeadNextStep>,
    pub status: Option<SupportLeadStatus>,
    pub updated_at: Option<i64>,
}

/// Remove one conversation's card; other threads are untouched.
pub fn clear_support_lead(store: &SupportStore, account: &str, thread_id: &str) {
    if thread_id.is_empty() {
        return;
    }
    store.transact_keep(account, LEADS_FILE, |raw| {
        let mut document = parse_document(raw);
        if document.leads.remove(thread_id).is_none() {
            return (None, ());
        }
        document.updated_at = now_millis();
        (Some(serialize(&document)), ())
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (SupportStore, tempfile::TempDir) {
        let dir = tempfile::tempdir().expect("tempdir");
        (SupportStore::with_root(dir.path()), dir)
    }

    #[test]
    fn defaults_and_unseen_threads_read_defaults() {
        let (store, _dir) = store();
        assert_eq!(load_support_lead(&store, "a", "t1"), SupportLead::default());
        assert_eq!(SupportLead::default().status, SupportLeadStatus::New);
        assert_eq!(SupportLead::default().next_step, SupportLeadNextStep::None);
    }

    #[test]
    fn patches_merge_and_truncate_summary_to_80() {
        let (store, _dir) = store();
        let summary = "字".repeat(120);
        let saved = save_support_lead(
            &store,
            "a",
            "t1",
            LeadPatch {
                intent: Some(SupportLeadIntent::High),
                budget: Some(SupportLeadBudget::Between1000And5000),
                summary: Some(summary.clone()),
                next_step: Some(SupportLeadNextStep::Quote),
                ..Default::default()
            },
        );
        assert_eq!(saved.summary.chars().count(), 80);
        let patched = save_support_lead(
            &store,
            "a",
            "t1",
            LeadPatch {
                status: Some(SupportLeadStatus::Won),
                ..Default::default()
            },
        );
        assert_eq!(patched.intent, SupportLeadIntent::High);
        assert_eq!(patched.status, SupportLeadStatus::Won);
        assert_eq!(
            load_support_lead(&store, "a", "t1").intent,
            SupportLeadIntent::High
        );
    }

    #[test]
    fn cards_are_isolated_per_thread_and_account() {
        let (store, _dir) = store();
        save_support_lead(
            &store,
            "a",
            "t1",
            LeadPatch {
                intent: Some(SupportLeadIntent::High),
                ..Default::default()
            },
        );
        save_support_lead(
            &store,
            "a",
            "t2",
            LeadPatch {
                intent: Some(SupportLeadIntent::Low),
                ..Default::default()
            },
        );
        assert_eq!(
            load_support_lead(&store, "a", "t1").intent,
            SupportLeadIntent::High
        );
        assert_eq!(
            load_support_lead(&store, "a", "t2").intent,
            SupportLeadIntent::Low
        );
        assert_eq!(load_support_lead(&store, "b", "t1"), SupportLead::default());
        clear_support_lead(&store, "a", "t1");
        assert_eq!(load_support_lead(&store, "a", "t1"), SupportLead::default());
        assert_eq!(
            load_support_lead(&store, "a", "t2").intent,
            SupportLeadIntent::Low
        );
    }

    #[test]
    fn corrupt_and_localized_values_fall_back_field_by_field() {
        let (store, _dir) = store();
        std::fs::create_dir_all(store.root().join("a")).unwrap();
        std::fs::write(
            store.root().join("a").join(LEADS_FILE),
            r#"{"version":1,"leads":{"t":{"intent":"高","categories":["产品咨询","","产品咨询",3],"budget":"1000_5000","summary":"x","status":"won"}}}"#,
        )
        .unwrap();
        let lead = load_support_lead(&store, "a", "t");
        assert_eq!(lead.intent, SupportLeadIntent::Unknown);
        assert_eq!(lead.categories, vec!["产品咨询"]);
        assert_eq!(lead.budget, SupportLeadBudget::Between1000And5000);
        assert_eq!(lead.status, SupportLeadStatus::Won);
        std::fs::write(store.root().join("a").join(LEADS_FILE), "oops").unwrap();
        assert_eq!(load_support_lead(&store, "a", "t"), SupportLead::default());
    }
}
