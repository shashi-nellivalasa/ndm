use std::sync::Arc;

use maglev_core::debrid::Service;
use maglev_core::error::{EngineError, ErrorCode};
use serde_json::{json, Value};
use tauri::State;

use crate::state::{err_val, ok_empty_val, res_unit_val, res_val, run_blocking_envelope, AppState};

fn parse_service(service: &str) -> Result<Service, EngineError> {
    Service::parse(service)
        .ok_or_else(|| EngineError::new(ErrorCode::InvalidArgument, "Unknown debrid service"))
}

#[tauri::command]
pub async fn debrid_set_token(
    state: State<'_, Arc<AppState>>,
    service: String,
    token: String,
) -> Result<Value, String> {
    let svc = match parse_service(&service) {
        Ok(s) => s,
        Err(e) => return Ok(err_val(&e)),
    };
    {
        let mut secrets = state.secrets.lock();
        let key = format!("debrid:{}", service.to_ascii_lowercase());
        if token.trim().is_empty() {
            secrets.remove(&key);
        } else {
            secrets.insert(key, token.clone());
        }
        drop(secrets);
        state.save_secrets();
    }
    if let Some(engine) = state.engine.lock().clone() {
        engine.debrid_set_token(svc, &token);
    } else {
        maglev_core::debrid::tokens::TOKENS.set(svc, &token);
    }
    Ok(ok_empty_val())
}

#[tauri::command]
pub async fn debrid_add(
    state: State<'_, Arc<AppState>>,
    source: String,
    options_json: String,
) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    Ok(run_blocking_envelope(move || res_val(engine.debrid_add(&source, &options_json))).await)
}

#[tauri::command]
pub async fn debrid_job_action(
    state: State<'_, Arc<AppState>>,
    job_id: String,
    action: String,
) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    Ok(run_blocking_envelope(move || res_val(engine.debrid_job_action(&job_id, &action))).await)
}

#[tauri::command]
pub async fn debrid_choose_files(
    state: State<'_, Arc<AppState>>,
    job_id: String,
    files_json: String,
) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    Ok(run_blocking_envelope(move || res_unit_val(engine.debrid_choose_files(&job_id, &files_json))).await)
}

#[tauri::command]
pub async fn debrid_to_torrent(
    state: State<'_, Arc<AppState>>,
    job_id: String,
) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    Ok(run_blocking_envelope(move || res_val(engine.debrid_to_torrent(&job_id))).await)
}

#[tauri::command]
pub async fn debrid_refresh_link(
    state: State<'_, Arc<AppState>>,
    job_id: String,
) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    Ok(run_blocking_envelope(move || res_unit_val(engine.debrid_refresh_link(&job_id))).await)
}

#[tauri::command]
pub async fn debrid_check(
    state: State<'_, Arc<AppState>>,
    service: String,
    source: String,
) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    Ok(run_blocking_envelope(move || res_val(engine.debrid_check(&service, &source))).await)
}

#[tauri::command]
pub async fn debrid_signin_start(
    state: State<'_, Arc<AppState>>,
    service: String,
) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    Ok(run_blocking_envelope(move || res_val(engine.debrid_signin_start(&service))).await)
}

#[tauri::command]
pub async fn debrid_signin_poll(
    state: State<'_, Arc<AppState>>,
    service: String,
) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    let app_state = state.inner().clone();
    let svc_lower = service.to_ascii_lowercase();
    let res = run_blocking_envelope(move || res_val(engine.debrid_signin_poll(&service))).await;
    if res.get("state").and_then(|v| v.as_str()) == Some("connected") {
        if let Some(key) = res.get("key").and_then(|v| v.as_str()) {
            app_state
                .secrets
                .lock()
                .insert(format!("debrid:{svc_lower}"), key.to_string());
            app_state.save_secrets();
            if let Some(svc) = Service::parse(&svc_lower) {
                if let Some(eng) = app_state.engine.lock().clone() {
                    eng.debrid_set_token(svc, key);
                }
            }
        }
    }
    // Strip the raw key before returning to UI.
    let mut sanitized = res;
    if let Some(obj) = sanitized.as_object_mut() {
        obj.remove("key");
    }
    Ok(sanitized)
}

#[tauri::command]
pub async fn debrid_signin_cancel(
    state: State<'_, Arc<AppState>>,
    service: String,
) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    Ok(run_blocking_envelope(move || res_unit_val(engine.debrid_signin_cancel(&service))).await)
}

#[tauri::command]
pub async fn debrid_check_key(
    state: State<'_, Arc<AppState>>,
    service: String,
    key: String,
) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    let app_state = state.inner().clone();
    let svc_lower = service.to_ascii_lowercase();
    let key_clone = key.clone();
    let res = run_blocking_envelope(move || res_val(engine.debrid_check_key(&service, &key))).await;
    if res.get("ok").and_then(|v| v.as_bool()) == Some(true) {
        app_state
            .secrets
            .lock()
            .insert(format!("debrid:{svc_lower}"), key_clone.clone());
        app_state.save_secrets();
        if let Some(svc) = Service::parse(&svc_lower) {
            if let Some(eng) = app_state.engine.lock().clone() {
                eng.debrid_set_token(svc, &key_clone);
            }
        }
    }
    Ok(res)
}

#[tauri::command]
pub async fn debrid_account(
    state: State<'_, Arc<AppState>>,
    service: String,
) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    Ok(run_blocking_envelope(move || res_val(engine.debrid_account(&service))).await)
}

#[tauri::command]
pub async fn debrid_accounts(state: State<'_, Arc<AppState>>) -> Result<Value, String> {
    let Ok(engine) = state.get_engine() else {
        return Ok(err_val(&EngineError::not_initialized()));
    };
    Ok(run_blocking_envelope(move || match engine.list() {
        Ok(v) => {
            let accounts = v.get("debrid_accounts").cloned().unwrap_or_else(|| json!([]));
            json!({ "ok": true, "accounts": accounts })
        }
        Err(e) => err_val(&e),
    })
    .await)
}
