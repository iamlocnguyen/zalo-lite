//! Pure Rust Zalo Web protocol, DPAPI session storage, SQLite WAL store, and in-process engine.
pub mod accounts_store;
pub mod api;
pub mod auth;
pub mod crypto;
#[cfg(windows)]
pub mod dpapi;
#[cfg(target_os = "macos")]
#[path = "dpapi_macos.rs"]
pub mod dpapi;
pub mod engine;
pub mod store;
pub mod sync;
pub mod ws;
