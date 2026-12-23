//! AI support workbench state, rules and automatic-reply automation.
//!
//! This module mirrors the desktop frontend's `support*.ts` modules with the
//! browser `localStorage` documents replaced by per-account JSON files under
//! the local app data directory ([`store::SupportStore`]). It is framework
//! independent: the GPUI chat view and the background automation share it.

pub mod ai_config_gate;
pub mod executor;
pub mod human_at;
pub mod leads;
pub mod records;
pub mod risk;
pub mod rules;
pub mod sent_ledger;
pub mod state;
pub mod store;

pub mod auto;
pub mod friend_auto;
pub mod group_auto;
pub mod group_mention;
pub mod lifecycle;

/// Env var that enables outgoing sends in the PoC desktop app.
pub const SEND_OPT_IN_ENV: &str = "GPUI_POC_SEND";

/// Whether outgoing sends are enabled for the process. Every send path — the
/// workbench's manual sends and every automatic reply/welcome — checks this
/// before contacting the hub, so a PoC run cannot send to a live account by
/// accident.
pub fn send_opt_in_enabled() -> bool {
    std::env::var_os(SEND_OPT_IN_ENV).is_some()
}

/// Shareable send permission read at the moment a send is about to start.
/// `SendGate::from_env` is the process default; tests construct an explicit
/// gate so automatic sending can be exercised without touching the process
/// environment (safe-during-parallel Rust 2024 cannot mutate env vars).
#[derive(Clone, Debug)]
pub struct SendGate {
    inner: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl Default for SendGate {
    fn default() -> Self {
        Self::from_env()
    }
}

impl SendGate {
    pub fn from_env() -> Self {
        Self::new(send_opt_in_enabled())
    }

    pub fn new(enabled: bool) -> Self {
        Self {
            inner: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(enabled)),
        }
    }

    pub fn enabled(&self) -> bool {
        self.inner.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn set(&self, enabled: bool) {
        self.inner
            .store(enabled, std::sync::atomic::Ordering::Relaxed);
    }
}
