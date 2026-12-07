use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

use maglev_core::error::EngineError;
use maglev_core::MaglevEngine;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use tokio::sync::oneshot;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GovernanceConfig {
    #[serde(default)]
    pub wifi_only: bool,
    #[serde(default)]
    pub ssid_whitelist: Vec<String>,
    #[serde(default)]
    pub charging_only: bool,
    #[serde(default)]
    pub battery_cutoff_pct: u32,
    #[serde(default)]
    pub auto_exit_on_complete: bool,
    #[serde(default = "default_true")]
    pub resume_after_restart: bool,
    #[serde(default)]
    pub vpn_only: bool,
    #[serde(default)]
    pub seed_on_mobile_data: bool,
    #[serde(default)]
    pub quick_add: bool,
    #[serde(default = "default_maglev")]
    pub debrid_default: String,
    #[serde(default)]
    pub appearance_mode: Option<String>,
    #[serde(default)]
    pub hide_from_gallery: bool,
    #[serde(default = "default_after")]
    pub auto_retry: String,
    #[serde(default = "default_retry_delay")]
    pub auto_retry_delay_min: u32,
    #[serde(default)]
    pub auto_retry_always: bool,
    #[serde(default)]
    pub download_parts: Option<u32>,
    #[serde(default)]
    pub stream_chunks: Option<u32>,
    #[serde(default)]
    pub video_quality: Option<String>,
    #[serde(default)]
    pub video_type: Option<String>,
    #[serde(default)]
    pub sound_language: Option<String>,
    #[serde(default)]
    pub audio_quality: Option<String>,
    #[serde(default)]
    pub audio_format: Option<String>,
    #[serde(default)]
    pub mp3_bitrate: Option<String>,
}

fn default_true() -> bool {
    true
}
fn default_maglev() -> String {
    "maglev".to_string()
}
fn default_after() -> String {
    "after".to_string()
}
fn default_retry_delay() -> u32 {
    5
}

impl Default for GovernanceConfig {
    fn default() -> Self {
        Self {
            wifi_only: false,
            ssid_whitelist: Vec::new(),
            charging_only: false,
            battery_cutoff_pct: 0,
            auto_exit_on_complete: false,
            resume_after_restart: true,
            vpn_only: false,
            seed_on_mobile_data: false,
            quick_add: false,
            debrid_default: default_maglev(),
            appearance_mode: None,
            hide_from_gallery: false,
            auto_retry: default_after(),
            auto_retry_delay_min: default_retry_delay(),
            auto_retry_always: false,
            download_parts: None,
            stream_chunks: None,
            video_quality: None,
            video_type: None,
            sound_language: None,
            audio_quality: None,
            audio_format: None,
            mp3_bitrate: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveBlock {
    pub tag: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cause: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub threshold_pct: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub level_pct: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resumes_at_ms: Option<i64>,
    pub since_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleRule {
    pub id: String,
    #[serde(default)]
    pub days: Vec<u8>,
    pub start: String,
    pub end: String,
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub down_bps: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub up_bps: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleConfig {
    pub enabled: bool,
    #[serde(default)]
    pub rules: Vec<ScheduleRule>,
    #[serde(default)]
    pub tz_offset_minutes: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEntry {
    pub id: String,
    pub url: String,
    pub title: String,
    pub visited_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserTabInfo {
    pub id: String,
    pub label: String,
    pub url: String,
    pub title: String,
    pub is_private: bool,
}

#[derive(Default)]
pub struct GovernanceState {
    pub config: GovernanceConfig,
    pub schedule: Option<ScheduleConfig>,
    pub active_blocks: Vec<ActiveBlock>,
    pub metered: bool,
    pub connected: bool,
    pub user_paused_all: bool,
}

#[derive(Default)]
pub struct BrowserRuntimeState {
    pub active_tab_id: Option<String>,
    pub tabs: HashMap<String, BrowserTabInfo>,
    pub visible: bool,
    pub bounds: (f64, f64, f64, f64),
    pub found_urls: Vec<Value>,
    pub blocked_count: u64,
    pub popup_policy: String,
    pub https_first: bool,
}

pub struct AppState {
    pub engine: Mutex<Option<Arc<MaglevEngine>>>,
    pub init_lock: Mutex<()>,
    pub data_dir: PathBuf,
    pub session_dir: PathBuf,
    pub default_download_dir: Mutex<PathBuf>,
    pub governance: Mutex<GovernanceState>,
    pub kv: Mutex<BTreeMap<String, String>>,
    pub secrets: Mutex<BTreeMap<String, String>>,
    pub history: Mutex<Vec<HistoryEntry>>,
    pub telemetry_started: AtomicBool,
    pub seen_finished: Mutex<HashMap<String, bool>>,
    pub http: reqwest::Client,
    pub video_cancels: Mutex<HashMap<String, oneshot::Sender<()>>>,
    pub assistant_cancels: Mutex<HashMap<String, oneshot::Sender<()>>>,
    pub browser: Mutex<BrowserRuntimeState>,
}

impl AppState {
    pub fn new(data_dir: PathBuf, default_download_dir: PathBuf) -> Self {
        let session_dir = data_dir.join("session");
        let _ = fs::create_dir_all(&data_dir);
        let _ = fs::create_dir_all(&session_dir);
        let _ = fs::create_dir_all(&default_download_dir);

        let kv = read_json_map(&data_dir.join("maglev-kv.json"));
        let secrets = read_json_map(&data_dir.join("maglev-secrets.json"));
        let history = read_json_vec(&data_dir.join("maglev-history.json"));

        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(45))
            .user_agent("Maglev/1.4 (Desktop; Tauri)")
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());

        // Restore saved debrid tokens into maglev-core's process-wide token table.
        for svc_name in ["torbox", "alldebrid", "realdebrid", "offcloud"] {
            if let Some(tok) = secrets.get(&format!("debrid:{svc_name}")) {
                if let Some(svc) = maglev_core::debrid::Service::parse(svc_name) {
                    maglev_core::debrid::tokens::TOKENS.set(svc, tok);
                }
            }
        }

        let mut gov = GovernanceState::default();
        gov.connected = true;

        Self {
            engine: Mutex::new(None),
            init_lock: Mutex::new(()),
            data_dir,
            session_dir,
            default_download_dir: Mutex::new(default_download_dir),
            governance: Mutex::new(gov),
            kv: Mutex::new(kv),
            secrets: Mutex::new(secrets),
            history: Mutex::new(history),
            telemetry_started: AtomicBool::new(false),
            seen_finished: Mutex::new(HashMap::new()),
            http,
            video_cancels: Mutex::new(HashMap::new()),
            assistant_cancels: Mutex::new(HashMap::new()),
            browser: Mutex::new(BrowserRuntimeState {
                popup_policy: "ask".to_string(),
                https_first: true,
                ..Default::default()
            }),
        }
    }

    pub fn get_engine(&self) -> Result<Arc<MaglevEngine>, EngineError> {
        self.engine
            .lock()
            .clone()
            .ok_or_else(EngineError::not_initialized)
    }

    pub fn save_kv(&self) {
        let map = self.kv.lock().clone();
        let _ = write_json_atomic(&self.data_dir.join("maglev-kv.json"), &map);
    }

    pub fn save_secrets(&self) {
        let map = self.secrets.lock().clone();
        let _ = write_json_atomic(&self.data_dir.join("maglev-secrets.json"), &map);
    }

    pub fn save_history(&self) {
        let items = self.history.lock().clone();
        let _ = write_json_atomic(&self.data_dir.join("maglev-history.json"), &items);
    }
}

fn read_json_map(path: &Path) -> BTreeMap<String, String> {
    fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn read_json_vec<T: for<'de> Deserialize<'de>>(path: &Path) -> Vec<T> {
    fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

pub fn write_json_atomic<T: Serialize>(path: &Path, data: &T) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("json.tmp");
    let bytes = serde_json::to_vec(data)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    fs::write(&tmp, bytes)?;
    fs::rename(&tmp, path)?;
    Ok(())
}

/// Runs a blocking `MaglevEngine` operation on Tokio's blocking pool so `MaglevEngine`'s internal
/// runtime (`handle.block_on`) never executes inside an async Tokio worker thread.
pub async fn run_blocking_envelope<F>(f: F) -> Value
where
    F: FnOnce() -> Value + Send + 'static,
{
    match tokio::task::spawn_blocking(move || {
        catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| {
            serde_json::from_str(&maglev_core::error::panic_envelope())
                .unwrap_or_else(|_| json!({ "ok": false, "code": "INTERNAL", "message": "Engine panic" }))
        })
    })
    .await
    {
        Ok(val) => val,
        Err(_) => err_val(&EngineError::internal("Engine task failed unexpectedly")),
    }
}

pub fn ok_val<T: Serialize>(payload: &T) -> Value {
    let mut m = Map::new();
    m.insert("ok".into(), Value::Bool(true));
    match serde_json::to_value(payload) {
        Ok(Value::Object(obj)) => {
            for (k, v) in obj {
                m.insert(k, v);
            }
        }
        Ok(Value::Null) => {}
        Ok(other) => {
            m.insert("value".into(), other);
        }
        Err(_) => {
            return err_val(&EngineError::internal("Couldn't encode engine response"));
        }
    }
    Value::Object(m)
}

pub fn ok_empty_val() -> Value {
    json!({ "ok": true })
}

pub fn err_val(e: &EngineError) -> Value {
    serde_json::from_str(&e.to_json())
        .unwrap_or_else(|_| json!({ "ok": false, "code": e.code.as_str(), "message": e.message }))
}

pub fn res_val<T: Serialize>(r: Result<T, EngineError>) -> Value {
    match r {
        Ok(v) => ok_val(&v),
        Err(e) => err_val(&e),
    }
}

pub fn res_unit_val(r: Result<(), EngineError>) -> Value {
    match r {
        Ok(()) => ok_empty_val(),
        Err(e) => err_val(&e),
    }
}
