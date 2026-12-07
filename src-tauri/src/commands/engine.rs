use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use maglev_core::engine::{set_network_off as core_set_network_off, STARTUP_HOLD};
use maglev_core::error::{EngineError, ErrorCode};
use maglev_core::http_dl::driver::disk_space_stats;
use maglev_core::MaglevEngine;
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, State};
use tauri_plugin_opener::OpenerExt;

use crate::state::{
    err_val, ok_empty_val, ok_val, res_unit_val, res_val, run_blocking_envelope, ActiveBlock,
    AppState, GovernanceConfig, GovernanceState, HistoryEntry, ScheduleConfig,
};

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[tauri::command]
pub async fn init_engine(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    config_json: String,
    download_dir: Option<String>,
) -> Result<Value, String> {
    let app_state = state.inner().clone();
    let dl_dir = download_dir
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| app_state.default_download_dir.lock().clone());

    {
        *app_state.default_download_dir.lock() = dl_dir.clone();
    }

    let val = run_blocking_envelope(move || {
        let _guard = app_state.init_lock.lock();
        if let Some(existing) = app_state.engine.lock().clone() {
            return ok_val(&existing.init_result());
        }
        let session = app_state.session_dir.to_string_lossy().into_owned();
        let dl = dl_dir.to_string_lossy().into_owned();
        match MaglevEngine::new(&config_json, &session, &dl) {
            Ok(engine) => {
                // On desktop & mobile Tauri, release startup hold immediately after governance eval.
                let _ = engine.set_transfers_allowed(true, STARTUP_HOLD);
                let init_res = engine.init_result();
                *app_state.engine.lock() = Some(engine);
                ok_val(&init_res)
            }
            Err(e) => err_val(&e),
        }
    })
    .await;

    if val.get("ok").and_then(|v| v.as_bool()) == Some(true) {
        crate::spawn_telemetry_loop(app, state.inner().clone());
    }
    Ok(val)
}

#[tauri::command]
pub async fn shutdown_engine(state: State<'_, Arc<AppState>>) -> Result<Value, String> {
    let app_state = state.inner().clone();
    Ok(run_blocking_envelope(move || {
        let _guard = app_state.init_lock.lock();
        let engine = app_state.engine.lock().take();
        match engine {
            Some(e) => res_unit_val(e.shutdown()),
            None => ok_empty_val(),
        }
    })
    .await)
}

#[tauri::command]
pub fn engine_version() -> Value {
    serde_json::from_str(&MaglevEngine::version()).unwrap_or_else(|_| json!({ "engine": "librqbit" }))
}

#[tauri::command]
pub async fn list_torrents(state: State<'_, Arc<AppState>>) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    Ok(run_blocking_envelope(move || res_val(engine.list())).await)
}

#[tauri::command]
pub async fn get_detail(state: State<'_, Arc<AppState>>, id: String) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    Ok(run_blocking_envelope(move || res_val(engine.detail(&id))).await)
}

#[tauri::command]
pub async fn get_piece_bitfield(
    state: State<'_, Arc<AppState>>,
    id: String,
) -> Result<Vec<u8>, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(Vec::new());
    };
    let res = tokio::task::spawn_blocking(move || {
        let mut grid = [0u8; maglev_core::simd::MATRIX_SIZE];
        if engine.piece_bitfield(&id, &mut grid) {
            grid.to_vec()
        } else {
            Vec::new()
        }
    })
    .await
    .unwrap_or_default();
    Ok(res)
}

#[tauri::command]
pub async fn stream_url(
    state: State<'_, Arc<AppState>>,
    id: String,
    file_index: i32,
) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    Ok(run_blocking_envelope(move || res_val(engine.stream_url(&id, file_index))).await)
}

#[tauri::command]
pub async fn resolve_metadata(
    state: State<'_, Arc<AppState>>,
    source: String,
    timeout_ms: i64,
) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    Ok(run_blocking_envelope(move || res_val(engine.resolve_metadata(&source, timeout_ms))).await)
}

#[tauri::command]
pub async fn resolve_activity(
    state: State<'_, Arc<AppState>>,
    info_hash: String,
) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    Ok(run_blocking_envelope(move || res_val(engine.resolve_activity(&info_hash))).await)
}

#[tauri::command]
pub async fn cancel_resolve(
    state: State<'_, Arc<AppState>>,
    info_hash: String,
) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    Ok(run_blocking_envelope(move || res_unit_val(engine.cancel_resolve(&info_hash))).await)
}

#[tauri::command]
pub async fn add_torrent(
    state: State<'_, Arc<AppState>>,
    source: String,
    options_json: String,
) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    Ok(run_blocking_envelope(move || res_val(engine.add_torrent(&source, &options_json))).await)
}

#[tauri::command]
pub async fn pause_torrent(state: State<'_, Arc<AppState>>, id: String) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    Ok(run_blocking_envelope(move || res_unit_val(engine.pause(&id))).await)
}

#[tauri::command]
pub async fn resume_torrent(state: State<'_, Arc<AppState>>, id: String) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    Ok(run_blocking_envelope(move || res_unit_val(engine.resume(&id))).await)
}

#[tauri::command]
pub async fn resume_anyway_torrent(
    state: State<'_, Arc<AppState>>,
    id: String,
) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    Ok(run_blocking_envelope(move || res_unit_val(engine.resume_anyway(&id))).await)
}

#[tauri::command]
pub async fn recheck_torrent(state: State<'_, Arc<AppState>>, id: String) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    Ok(run_blocking_envelope(move || res_unit_val(engine.recheck(&id))).await)
}

#[tauri::command]
pub async fn delete_torrent(
    state: State<'_, Arc<AppState>>,
    id: String,
    delete_files: bool,
) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    Ok(run_blocking_envelope(move || res_unit_val(engine.delete(&id, delete_files))).await)
}

#[tauri::command]
pub async fn pause_all(state: State<'_, Arc<AppState>>) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    state.governance.lock().user_paused_all = true;
    Ok(run_blocking_envelope(move || match engine.list() {
        Ok(list) => {
            if let Some(torrents) = list.get("torrents").and_then(|v| v.as_array()) {
                for t in torrents {
                    if let Some(id) = t.get("id").and_then(|v| v.as_str()) {
                        let _ = engine.pause(id);
                    }
                }
            }
            if let Some(downloads) = list.get("downloads").and_then(|v| v.as_array()) {
                for d in downloads {
                    if let Some(id) = d.get("id").and_then(|v| v.as_str()) {
                        let _ = engine.pause_download(id);
                    }
                }
            }
            ok_empty_val()
        }
        Err(e) => err_val(&e),
    })
    .await)
}

#[tauri::command]
pub async fn resume_all(state: State<'_, Arc<AppState>>) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    state.governance.lock().user_paused_all = false;
    Ok(run_blocking_envelope(move || match engine.list() {
        Ok(list) => {
            if let Some(torrents) = list.get("torrents").and_then(|v| v.as_array()) {
                for t in torrents {
                    let paused_by = t.get("paused_by").and_then(|v| v.as_str());
                    if paused_by == Some("user") {
                        if let Some(id) = t.get("id").and_then(|v| v.as_str()) {
                            let _ = engine.resume(id);
                        }
                    }
                }
            }
            if let Some(downloads) = list.get("downloads").and_then(|v| v.as_array()) {
                for d in downloads {
                    let st = d.get("state").and_then(|v| v.as_str());
                    let paused_by = d.get("paused_by").and_then(|v| v.as_str());
                    if st == Some("paused") && paused_by == Some("user") {
                        if let Some(id) = d.get("id").and_then(|v| v.as_str()) {
                            let _ = engine.resume_download(id);
                        }
                    }
                }
            }
            ok_empty_val()
        }
        Err(e) => err_val(&e),
    })
    .await)
}

#[tauri::command]
pub async fn set_included_files(
    state: State<'_, Arc<AppState>>,
    id: String,
    indices_json: String,
) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    Ok(run_blocking_envelope(move || res_unit_val(engine.set_included_files(&id, &indices_json)))
        .await)
}

#[tauri::command]
pub async fn set_file_priorities(
    state: State<'_, Arc<AppState>>,
    id: String,
    priorities_json: String,
) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    Ok(
        run_blocking_envelope(move || res_unit_val(engine.set_file_priorities(&id, &priorities_json)))
            .await,
    )
}

#[tauri::command]
pub async fn remove_files(
    state: State<'_, Arc<AppState>>,
    id: String,
    indices_json: String,
) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    Ok(run_blocking_envelope(move || res_val(engine.remove_files(&id, &indices_json))).await)
}

#[tauri::command]
pub async fn reannounce_torrent(
    state: State<'_, Arc<AppState>>,
    id: String,
) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    Ok(run_blocking_envelope(move || res_unit_val(engine.reannounce(&id))).await)
}

#[tauri::command]
pub async fn add_trackers(
    state: State<'_, Arc<AppState>>,
    id: String,
    urls_json: String,
) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    Ok(run_blocking_envelope(move || res_val(engine.add_trackers(&id, &urls_json))).await)
}

#[tauri::command]
pub async fn remove_tracker(
    state: State<'_, Arc<AppState>>,
    id: String,
    url: String,
) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    Ok(run_blocking_envelope(move || res_val(engine.remove_tracker(&id, &url))).await)
}

#[tauri::command]
pub async fn export_torrent(
    state: State<'_, Arc<AppState>>,
    id: String,
    dest_path: String,
) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    Ok(run_blocking_envelope(move || res_val(engine.export_torrent(&id, &dest_path))).await)
}

#[tauri::command]
pub async fn set_torrent_limits(
    state: State<'_, Arc<AppState>>,
    id: String,
    limits_json: String,
) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    Ok(run_blocking_envelope(move || res_unit_val(engine.set_torrent_limits(&id, &limits_json))).await)
}

#[tauri::command]
pub async fn move_storage(
    state: State<'_, Arc<AppState>>,
    id: String,
    dest_dir: String,
) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    Ok(run_blocking_envelope(move || res_unit_val(engine.move_storage(&id, &dest_dir))).await)
}

#[tauri::command]
pub async fn set_global_limits(
    state: State<'_, Arc<AppState>>,
    down_bps: i64,
    up_bps: i64,
) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    Ok(run_blocking_envelope(move || res_unit_val(engine.set_global_limits(down_bps, up_bps))).await)
}

#[tauri::command]
pub async fn apply_config(
    state: State<'_, Arc<AppState>>,
    config_json: String,
) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    Ok(run_blocking_envelope(move || res_val(engine.apply_config(&config_json))).await)
}

#[tauri::command]
pub async fn get_effective_config(state: State<'_, Arc<AppState>>) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    Ok(run_blocking_envelope(move || ok_val(&engine.effective_config())).await)
}

#[tauri::command]
pub async fn set_transfers_allowed(
    state: State<'_, Arc<AppState>>,
    allowed: bool,
    reason: String,
) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    Ok(run_blocking_envelope(move || res_unit_val(engine.set_transfers_allowed(allowed, &reason)))
        .await)
}

#[tauri::command]
pub async fn set_network_metered(
    state: State<'_, Arc<AppState>>,
    metered: bool,
) -> Result<Value, String> {
    state.governance.lock().metered = metered;
    if let Ok(engine) = state.get_engine() {
        engine.set_network_metered(metered);
    }
    Ok(ok_empty_val())
}

#[tauri::command]
pub fn set_network_off(off: bool) -> Value {
    core_set_network_off(off);
    ok_empty_val()
}

#[tauri::command]
pub async fn network_changed(state: State<'_, Arc<AppState>>) -> Result<Value, String> {
    if let Ok(engine) = state.get_engine() {
        let _ = run_blocking_envelope(move || {
            engine.network_changed();
            ok_empty_val()
        })
        .await;
    }
    Ok(ok_empty_val())
}

#[tauri::command]
pub async fn scan_file_health_now(state: State<'_, Arc<AppState>>) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    Ok(run_blocking_envelope(move || res_val(engine.scan_file_health_now())).await)
}

#[tauri::command]
pub async fn file_health(state: State<'_, Arc<AppState>>, id: String) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    Ok(run_blocking_envelope(move || res_val(engine.file_health(&id))).await)
}

#[tauri::command]
pub async fn set_health(
    state: State<'_, Arc<AppState>>,
    id: String,
    tag: String,
) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    Ok(run_blocking_envelope(move || res_unit_val(engine.set_health(&id, &tag))).await)
}

#[tauri::command]
pub async fn release_to_health(state: State<'_, Arc<AppState>>, id: String) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    Ok(run_blocking_envelope(move || res_val(engine.release_to_health(&id))).await)
}

#[tauri::command]
pub async fn resolve_files(
    state: State<'_, Arc<AppState>>,
    id: String,
    action: String,
    indices_json: String,
    dir: String,
) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    Ok(run_blocking_envelope(move || {
        res_unit_val(engine.resolve_files(&id, &action, &indices_json, &dir))
    })
    .await)
}

// ---- URL & Stream Downloads ----

#[tauri::command]
pub async fn probe_url(
    state: State<'_, Arc<AppState>>,
    url: String,
    options_json: String,
    timeout_ms: i64,
) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    Ok(
        run_blocking_envelope(move || res_val(engine.probe_url(&url, &options_json, timeout_ms)))
            .await,
    )
}

#[tauri::command]
pub async fn probe_stream(
    state: State<'_, Arc<AppState>>,
    url: String,
    options_json: String,
    timeout_ms: i64,
) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    Ok(
        run_blocking_envelope(move || res_val(engine.probe_stream(&url, &options_json, timeout_ms)))
            .await,
    )
}

#[tauri::command]
pub async fn add_download(
    state: State<'_, Arc<AppState>>,
    url: String,
    options_json: String,
) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    Ok(run_blocking_envelope(move || res_val(engine.add_download(&url, &options_json))).await)
}

#[tauri::command]
pub async fn finish_mux(
    state: State<'_, Arc<AppState>>,
    id: String,
    ok: bool,
    error_message: String,
) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    Ok(run_blocking_envelope(move || {
        res_unit_val(engine.finish_mux(&id, ok, &error_message))
    })
    .await)
}

#[tauri::command]
pub async fn set_mux_progress(
    state: State<'_, Arc<AppState>>,
    id: String,
    permille: i32,
) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    Ok(run_blocking_envelope(move || res_unit_val(engine.set_mux_progress(&id, permille))).await)
}

#[tauri::command]
pub async fn allow_lan_host(state: State<'_, Arc<AppState>>, id: String) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    Ok(run_blocking_envelope(move || res_unit_val(engine.allow_lan_host(&id))).await)
}

#[tauri::command]
pub async fn pause_download(state: State<'_, Arc<AppState>>, id: String) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    Ok(run_blocking_envelope(move || res_unit_val(engine.pause_download(&id))).await)
}

#[tauri::command]
pub async fn resume_download(state: State<'_, Arc<AppState>>, id: String) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    Ok(run_blocking_envelope(move || res_unit_val(engine.resume_download(&id))).await)
}

#[tauri::command]
pub async fn resume_download_anyway(
    state: State<'_, Arc<AppState>>,
    id: String,
) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    Ok(run_blocking_envelope(move || res_unit_val(engine.resume_download_anyway(&id))).await)
}

#[tauri::command]
pub async fn retry_download(state: State<'_, Arc<AppState>>, id: String) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    Ok(run_blocking_envelope(move || res_unit_val(engine.retry_download(&id))).await)
}

#[tauri::command]
pub async fn remove_download(
    state: State<'_, Arc<AppState>>,
    id: String,
    delete_files: bool,
) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    Ok(run_blocking_envelope(move || res_unit_val(engine.remove_download(&id, delete_files))).await)
}

#[tauri::command]
pub async fn refresh_download_url(
    state: State<'_, Arc<AppState>>,
    id: String,
    url: String,
    options_json: String,
) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    Ok(run_blocking_envelope(move || {
        res_unit_val(engine.refresh_download_url(&id, &url, &options_json))
    })
    .await)
}

#[tauri::command]
pub async fn set_download_limits(
    state: State<'_, Arc<AppState>>,
    id: String,
    json_str: String,
) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    Ok(run_blocking_envelope(move || res_unit_val(engine.set_download_limits(&id, &json_str))).await)
}

#[tauri::command]
pub async fn sort_preview(
    state: State<'_, Arc<AppState>>,
    request_json: String,
) -> Result<Value, String> {
    let folders = state
        .engine
        .lock()
        .as_ref()
        .map(|e| e.sort_folders())
        .unwrap_or_default();
    let out = maglev_core::sort::sort_preview_json_with_folders(&request_json, &folders);
    Ok(serde_json::from_str(&out).unwrap_or_else(|_| json!({ "folder": null, "known": false })))
}

// ---- Storage, Governance, Opener ----

#[tauri::command]
pub fn check_free_space(state: State<'_, Arc<AppState>>, path: Option<String>) -> Value {
    let target = path
        .filter(|p| !p.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| state.default_download_dir.lock().clone());
    let (free_bytes, total_bytes) = disk_space_stats(&target).unwrap_or((0, 0));
    json!({
        "ok": true,
        "path": target.to_string_lossy(),
        "freeBytes": free_bytes,
        "totalBytes": total_bytes,
        "mode": "direct"
    })
}

#[tauri::command]
pub fn get_storage_status(state: State<'_, Arc<AppState>>) -> Value {
    let default_path = state.default_download_dir.lock().clone();
    json!({
        "defaultPath": default_path.to_string_lossy(),
        "mode": "direct",
        "fallback": false,
        "safLost": false
    })
}

#[tauri::command]
pub fn set_download_folder(state: State<'_, Arc<AppState>>, path: String) -> Value {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return err_val(&EngineError::new(ErrorCode::InvalidArgument, "Folder path is empty"));
    }
    let pb = PathBuf::from(trimmed);
    if let Err(e) = std::fs::create_dir_all(&pb) {
        return err_val(&EngineError::new(
            ErrorCode::Permission,
            format!("Maglev can't write to that folder: {e}"),
        ));
    }
    *state.default_download_dir.lock() = pb;
    ok_empty_val()
}

#[tauri::command]
pub fn set_governance(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    config: GovernanceConfig,
) -> Value {
    let mut gov = state.governance.lock();
    gov.config = config;
    let blocks = evaluate_blocks(&gov);
    gov.active_blocks = blocks.clone();
    drop(gov);

    if let Ok(engine) = state.get_engine() {
        let blocked_reasons: Vec<String> = blocks.iter().map(|b| b.tag.clone()).collect();
        for tag in ["wifi_only", "vpn_required", "schedule", "charging_only", "battery"] {
            let allowed = !blocked_reasons.iter().any(|r| r == tag);
            let _ = engine.set_transfers_allowed(allowed, tag);
        }
    }
    let _ = app.emit("maglev://blocks", &blocks);
    ok_empty_val()
}

fn evaluate_blocks(gov: &GovernanceState) -> Vec<ActiveBlock> {
    let mut blocks = Vec::new();
    let ts = now_ms();
    if !gov.connected {
        blocks.push(ActiveBlock {
            tag: "offline".to_string(),
            cause: None,
            threshold_pct: None,
            level_pct: None,
            resumes_at_ms: None,
            since_ms: ts,
        });
    }
    if gov.config.wifi_only && gov.metered {
        blocks.push(ActiveBlock {
            tag: "wifi_only".to_string(),
            cause: Some("metered".to_string()),
            threshold_pct: None,
            level_pct: None,
            resumes_at_ms: None,
            since_ms: ts,
        });
    }
    if let Some(sched) = &gov.schedule {
        if sched.enabled && is_schedule_pausing(sched) {
            blocks.push(ActiveBlock {
                tag: "schedule".to_string(),
                cause: None,
                threshold_pct: None,
                level_pct: None,
                resumes_at_ms: None,
                since_ms: ts,
            });
        }
    }
    blocks
}

fn parse_hhmm(s: &str) -> Option<u16> {
    let (h_str, m_str) = s.split_once(':')?;
    let h: u16 = h_str.parse().ok()?;
    let m: u16 = m_str.parse().ok()?;
    if h < 24 && m < 60 {
        Some(h * 60 + m)
    } else {
        None
    }
}

fn is_schedule_pausing(sched: &ScheduleConfig) -> bool {
    let unix_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let local_secs = unix_secs + (sched.tz_offset_minutes as i64) * 60;
    let day_index = local_secs.div_euclid(86_400);
    // 1970-01-01 was Thursday (day 3 where 0 = Monday .. 6 = Sunday).
    let weekday = ((day_index + 3).rem_euclid(7)) as u8;
    let prev_weekday = (weekday + 6) % 7;
    let mins_in_day = (local_secs.rem_euclid(86_400) / 60) as u16;

    sched.rules.iter().any(|rule| {
        if rule.action != "pause" {
            return false;
        }
        let (Some(start), Some(end)) = (parse_hhmm(&rule.start), parse_hhmm(&rule.end)) else {
            return false;
        };
        let day_match = |d: u8| rule.days.is_empty() || rule.days.contains(&d);
        if start == end {
            day_match(weekday)
        } else if start < end {
            day_match(weekday) && mins_in_day >= start && mins_in_day < end
        } else {
            (day_match(weekday) && mins_in_day >= start)
                || (day_match(prev_weekday) && mins_in_day < end)
        }
    })
}

#[tauri::command]
pub fn get_active_blocks(state: State<'_, Arc<AppState>>) -> Vec<ActiveBlock> {
    state.governance.lock().active_blocks.clone()
}

#[tauri::command]
pub fn set_schedule(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    config: ScheduleConfig,
) -> Value {
    let mut gov = state.governance.lock();
    gov.schedule = Some(config);
    let blocks = evaluate_blocks(&gov);
    gov.active_blocks = blocks.clone();
    drop(gov);
    let _ = app.emit("maglev://blocks", &blocks);
    ok_empty_val()
}

#[tauri::command]
pub fn get_schedule_status(state: State<'_, Arc<AppState>>) -> Value {
    let gov = state.governance.lock();
    let cfg = gov.schedule.clone().unwrap_or_default();
    let active = !cfg.enabled || !is_schedule_pausing(&cfg);
    json!({ "config": cfg, "active": active })
}

#[tauri::command]
pub fn get_network_state(state: State<'_, Arc<AppState>>) -> Value {
    let gov = state.governance.lock();
    json!({ "ok": true, "metered": gov.metered, "connected": gov.connected })
}

#[tauri::command]
pub fn open_path(app: AppHandle, path: String) -> Value {
    match app.opener().open_path(&path, None::<&str>) {
        Ok(()) => ok_empty_val(),
        Err(e) => err_val(&EngineError::new(ErrorCode::NoApp, format!("{e}"))),
    }
}

#[tauri::command]
pub fn reveal_path(app: AppHandle, path: String) -> Value {
    #[cfg(not(target_os = "android"))]
    {
        match app.opener().reveal_item_in_dir(&path) {
            Ok(()) => ok_empty_val(),
            Err(e) => err_val(&EngineError::new(ErrorCode::NotFound, format!("{e}"))),
        }
    }
    #[cfg(target_os = "android")]
    {
        let _ = (app, path);
        err_val(&EngineError::new(
            ErrorCode::NoApp,
            "Revealing files in a folder isn't supported on Android.",
        ))
    }
}

// ---- Persistent KV, Secrets & History ----

#[tauri::command]
pub fn kv_get(state: State<'_, Arc<AppState>>, key: String) -> Option<String> {
    state.kv.lock().get(&key).cloned()
}

#[tauri::command]
pub fn kv_set(state: State<'_, Arc<AppState>>, key: String, value: String) {
    state.kv.lock().insert(key, value);
    state.save_kv();
}

#[tauri::command]
pub fn kv_remove(state: State<'_, Arc<AppState>>, key: String) {
    state.kv.lock().remove(&key);
    state.save_kv();
}

#[tauri::command]
pub fn kv_export_all(state: State<'_, Arc<AppState>>) -> BTreeMap<String, String> {
    state.kv.lock().clone()
}

#[tauri::command]
pub fn kv_import_all(state: State<'_, Arc<AppState>>, entries: BTreeMap<String, String>) {
    let mut kv = state.kv.lock();
    for (k, v) in entries {
        kv.insert(k, v);
    }
    drop(kv);
    state.save_kv();
}

#[tauri::command]
pub fn secret_get(state: State<'_, Arc<AppState>>, key: String) -> Option<String> {
    state.secrets.lock().get(&key).cloned()
}

#[tauri::command]
pub fn secret_set(state: State<'_, Arc<AppState>>, key: String, value: String) {
    state.secrets.lock().insert(key, value);
    state.save_secrets();
}

#[tauri::command]
pub fn secret_remove(state: State<'_, Arc<AppState>>, key: String) {
    state.secrets.lock().remove(&key);
    state.save_secrets();
}

#[tauri::command]
pub fn history_list(state: State<'_, Arc<AppState>>) -> Vec<HistoryEntry> {
    state.history.lock().clone()
}

#[tauri::command]
pub fn history_add(state: State<'_, Arc<AppState>>, entry: HistoryEntry) {
    let mut hist = state.history.lock();
    hist.retain(|h| h.url != entry.url);
    hist.insert(0, entry);
    if hist.len() > 500 {
        hist.truncate(500);
    }
    drop(hist);
    state.save_history();
}

#[tauri::command]
pub fn history_clear(state: State<'_, Arc<AppState>>, since_ms: Option<i64>) {
    let mut hist = state.history.lock();
    match since_ms {
        Some(cutoff) => hist.retain(|h| h.visited_at < cutoff),
        None => hist.clear(),
    }
    drop(hist);
    state.save_history();
}
