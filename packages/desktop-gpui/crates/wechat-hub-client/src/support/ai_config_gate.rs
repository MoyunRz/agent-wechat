//! The AI-configuration gate for automatic takeover.
//!
//! Every automatic execution path asks the same question through
//! [`super::state::ai_configured`] — is this account's AI usable? This module
//! caches the daemon's answer so synchronous automation code can consult it and
//! refreshes it when the AI settings write. Unknown or unreadable reads as
//! **not configured** (fail closed).

use super::state::ai_configured;
use crate::models::AiConfig;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// What the automation needs about an account's AI, after one cached read.
#[derive(Clone, Debug, Default)]
pub struct SupportAiGate {
    pub loaded: bool,
    pub configured: bool,
    pub model: String,
    pub reasoning: String,
    pub config: Option<AiConfig>,
}

impl SupportAiGate {
    fn from_config(config: &AiConfig) -> Self {
        let fields = super::state::SupportAiConfigFields {
            base_url: Some(config.base_url.clone()),
            key_configured: Some(config.key_configured),
            model: Some(config.model.clone()),
            models: Some(config.models.clone()),
        };
        let model = if config.model.is_empty() {
            config.models.first().cloned().unwrap_or_default()
        } else {
            config.model.clone()
        };
        Self {
            loaded: true,
            configured: ai_configured(Some(&fields)),
            model,
            reasoning: config.reasoning.clone(),
            config: Some(config.clone()),
        }
    }
}

/// Shared cache of AI gates keyed by account.
#[derive(Clone, Default)]
pub struct SupportAiGateCache {
    gates: Arc<Mutex<HashMap<String, SupportAiGate>>>,
}

impl SupportAiGateCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// The cached gate for one account; the unknown gate when unread.
    pub fn gate(&self, account: &str) -> SupportAiGate {
        self.gates
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(account)
            .cloned()
            .unwrap_or_default()
    }

    /// Synchronous answer: unknown and unreadable both read as false.
    pub fn ai_configured(&self, account: &str) -> bool {
        self.gate(account).configured
    }

    pub fn store(&self, account: &str, gate: SupportAiGate) {
        self.gates
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(account.to_owned(), gate);
    }

    /// Read one account's AI configuration into the cache. A failed read
    /// stores the unknown gate so automation stays closed.
    pub fn refresh(&self, account: &str, config: Option<&AiConfig>) -> SupportAiGate {
        let gate = match config {
            Some(config) => SupportAiGate::from_config(config),
            None => SupportAiGate::default(),
        };
        self.store(account, gate.clone());
        gate
    }

    pub fn clear(&self, account: &str) {
        self.gates
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(account);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_account_reads_as_not_configured() {
        let cache = SupportAiGateCache::new();
        assert!(!cache.ai_configured("a"));
        let gate = cache.gate("a");
        assert!(!gate.loaded);
        assert!(!gate.configured);
        assert!(gate.model.is_empty());
    }

    #[test]
    fn refresh_from_config_sets_gate_and_failed_read_closes() {
        let cache = SupportAiGateCache::new();
        let config = AiConfig {
            base_url: "https://api.example.com".into(),
            models: vec!["gpt-4o-mini".into()],
            model: String::new(),
            reasoning: "high".into(),
            key_configured: true,
            updated_at: None,
        };
        let gate = cache.refresh("a", Some(&config));
        assert!(gate.configured);
        assert_eq!(gate.model, "gpt-4o-mini");
        assert_eq!(gate.reasoning, "high");
        assert!(cache.ai_configured("a"));
        let failed = cache.refresh("a", None);
        assert!(!failed.configured);
        assert!(!cache.ai_configured("a"));
    }
}
