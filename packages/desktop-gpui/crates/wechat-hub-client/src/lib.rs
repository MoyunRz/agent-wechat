//! Shared Rust core for Agent WeChat desktop frontends.
//!
//! This crate contains the hub `/v1` HTTP and SSE client, desktop settings and
//! keyring access, UI-independent chat state, background task helpers and local
//! media helpers. It does not depend on GPUI, Tauri or any windowing toolkit, so
//! desktop frontends can reuse and test the same behavior.

pub mod client;
pub mod config;
pub mod media;
pub mod models;
pub mod state;
pub mod support;
pub mod tasks;

pub use client::HubClient;
pub use config::{Config, Connection};
pub use models::*;
pub use state::{ChatState, EventEffect};
pub use tasks::{ChatSnapshot, LoginUpdate};
