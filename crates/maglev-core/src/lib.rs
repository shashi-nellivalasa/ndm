//! Maglev Core: the native BitTorrent engine behind the Android app.
//!
//! The engine wraps librqbit 9.x. Everything the app sees goes through JSON
//! shapes defined in `types.rs` and `config.rs`, with error codes from `error.rs`.
//!
//! Pure, JVM-free and session-free modules (unit tested on any host):
//! `activity`, `config`, `debrid` (the clients and parsers; only `http::send` touches the network), `error`, `file_health`, `filters` (all but its JNI exports), `http_dl` (all but its driver), `mp3`, `ogg_opus`, `sort`, `source`, `scheduler`, `meta`, `priority`, `readiness`, `relocate`, `storage_guard`, `torrent_limits`, `trackers`, `simd`, and the parsing half of `streaming`.

pub mod activity;
pub mod android_log;
pub mod config;
pub mod debrid;
pub mod engine;
pub mod error;
pub mod file_health;
pub mod filters;
pub mod http_dl;
pub mod meta;
pub mod mp3;
pub mod peer_diag;
pub mod ogg_opus;
pub mod priority;
pub mod readiness;
pub mod relocate;
pub mod scheduler;
pub mod simd;
pub mod sort;
pub mod source;
pub mod storage_guard;
pub mod streaming;
pub mod timing;
pub mod torrent_limits;
pub mod trackers;
pub mod types;

#[cfg(feature = "jni-bridge")]
pub mod jni;

pub use config::NativeConfig;
pub use engine::MaglevEngine;
pub use error::{EngineError, ErrorCode};
