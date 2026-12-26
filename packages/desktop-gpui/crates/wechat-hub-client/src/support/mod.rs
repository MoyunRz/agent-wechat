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
