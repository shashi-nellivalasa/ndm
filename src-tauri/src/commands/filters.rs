use std::path::PathBuf;
use std::sync::Arc;

use maglev_core::filters::{
    self, check, compile_to_file, cosmetic, drop_pending, hidden_selectors, inspect, load,
    load_resources, redirect, rewrite, ListSpec,
};
use serde_json::{json, Value};
use tauri::{AppHandle, Manager, State};

use crate::state::AppState;

fn filter_dir(state: &AppState) -> PathBuf {
    let dir = state.data_dir.join("browser").join("filters");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

#[tauri::command]
pub async fn filters_init_default(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
) -> Result<Value, String> {
    let dir = filter_dir(&state);
    let bin_path = dir.join("engine.bin");
    let bundled = app
        .path()
        .resolve("resources/maglev-fixes.txt", tauri::path::BaseDirectory::Resource)
        .ok()
        .filter(|p| p.is_file());

    let res = tokio::task::spawn_blocking(move || {
        if bin_path.is_file() {
            if let Ok(sz) = load(&bin_path.to_string_lossy(), -1) {
                return json!({ "ok": true, "bytes": sz, "cached": true });
            }
        }
        if let Some(fixes_path) = bundled {
            let specs = vec![ListSpec {
                id: "maglev-fixes".to_string(),
                path: fixes_path.to_string_lossy().into_owned(),
                format: "standard".to_string(),
                trusted: true,
            }];
            match compile_to_file(1, &specs, &bin_path.to_string_lossy()) {
                Ok(compiled) => {
                    let _ = load(&bin_path.to_string_lossy(), compiled.epoch);
                    json!({ "ok": true, "bytes": compiled.bytes, "ms": compiled.ms, "cached": false })
                }
                Err(e) => serde_json::from_str(&e.to_json()).unwrap_or_else(|_| json!({ "ok": false })),
            }
        } else {
            json!({ "ok": false, "code": "FILTERS_UNREADABLE", "message": "Default filter list missing" })
        }
    })
    .await
    .map_err(|e| format!("{e}"))?;

    Ok(res)
}

#[tauri::command]
pub async fn filters_compile(
    state: State<'_, Arc<AppState>>,
    epoch: i64,
    specs: Vec<ListSpec>,
    out_file_name: Option<String>,
) -> Result<Value, String> {
    let out_path = filter_dir(&state)
        .join(out_file_name.unwrap_or_else(|| "engine.bin".to_string()))
        .to_string_lossy()
        .into_owned();
    tokio::task::spawn_blocking(move || match compile_to_file(epoch, &specs, &out_path) {
        Ok(c) => json!({ "ok": true, "epoch": c.epoch, "bytes": c.bytes, "ms": c.ms, "path": out_path }),
        Err(e) => serde_json::from_str(&e.to_json()).unwrap_or_else(|_| json!({ "ok": false })),
    })
    .await
    .map_err(|e| format!("{e}"))
}

#[tauri::command]
pub async fn filters_load(
    state: State<'_, Arc<AppState>>,
    path: Option<String>,
    epoch: i64,
) -> Result<Value, String> {
    let target = path.unwrap_or_else(|| {
        filter_dir(&state)
            .join("engine.bin")
            .to_string_lossy()
            .into_owned()
    });
    tokio::task::spawn_blocking(move || match load(&target, epoch) {
        Ok(size) => json!({ "ok": true, "bytes": size }),
        Err(e) => serde_json::from_str(&e.to_json()).unwrap_or_else(|_| json!({ "ok": false })),
    })
    .await
    .map_err(|e| format!("{e}"))
}

#[tauri::command]
pub fn filters_drop_pending(epoch: i64) {
    drop_pending(epoch);
}

#[tauri::command]
pub fn filters_check(url: String, source: String, kind: String, method: String) -> i32 {
    check(&url, &source, &kind, &method)
}

#[tauri::command]
pub async fn filters_inspect(
    path: String,
    format: String,
    old_path: String,
) -> Result<Value, String> {
    tokio::task::spawn_blocking(move || match inspect(&path, &format, &old_path) {
        Ok(i) => json!({ "ok": true, "rules": i.rules, "badLines": i.bad_lines, "added": i.added, "removed": i.removed }),
        Err(e) => serde_json::from_str(&e.to_json()).unwrap_or_else(|_| json!({ "ok": false })),
    })
    .await
    .map_err(|e| format!("{e}"))
}

#[tauri::command]
pub fn filters_cosmetic(url: String) -> Value {
    let c = cosmetic(&url);
    serde_json::to_value(c).unwrap_or_else(|_| json!({ "ready": false }))
}

#[tauri::command]
pub fn filters_hidden_selectors(
    classes: Vec<String>,
    ids: Vec<String>,
    exceptions: Vec<String>,
) -> Vec<String> {
    hidden_selectors(&classes, &ids, &exceptions)
}

#[tauri::command]
pub fn filters_load_resources(path: String) -> Value {
    match load_resources(&path) {
        Ok(count) => json!({ "ok": true, "count": count }),
        Err(e) => serde_json::from_str(&e.to_json()).unwrap_or_else(|_| json!({ "ok": false })),
    }
}

#[tauri::command]
pub fn filters_redirect(
    url: String,
    source: String,
    kind: String,
    method: String,
) -> Option<String> {
    redirect(&url, &source, &kind, &method)
}

#[tauri::command]
pub fn filters_rewrite(url: String, source: String) -> Option<String> {
    rewrite(&url, &source)
}

#[tauri::command]
pub async fn filters_download_and_compile(
    state: State<'_, Arc<AppState>>,
    lists: Vec<(String, String, String, bool)>,
    epoch: i64,
) -> Result<Value, String> {
    let dir = filter_dir(&state);
    let client = state.http.clone();
    let mut specs = Vec::with_capacity(lists.len());

    for (id, url, format, trusted) in lists {
        let safe_id: String = id
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
            .collect();
        let file_path = dir.join(format!("{safe_id}.txt"));
        if url.starts_with("http://") || url.starts_with("https://") {
            let resp = client
                .get(&url)
                .send()
                .await
                .map_err(|e| format!("Failed fetching list {id}: {e}"))?;
            if !resp.status().is_success() {
                return Ok(json!({
                    "ok": false,
                    "code": "HTTP_STATUS",
                    "message": format!("Filter list {id} returned HTTP {}", resp.status())
                }));
            }
            let bytes = resp
                .bytes()
                .await
                .map_err(|e| format!("Failed reading list {id}: {e}"))?;
            std::fs::write(&file_path, &bytes)
                .map_err(|e| format!("Failed saving list {id}: {e}"))?;
            specs.push(ListSpec {
                id,
                path: file_path.to_string_lossy().into_owned(),
                format,
                trusted,
            });
        } else if std::path::Path::new(&url).is_file() {
            specs.push(ListSpec {
                id,
                path: url,
                format,
                trusted,
            });
        }
    }

    let out_path = dir.join("engine.bin").to_string_lossy().into_owned();
    tokio::task::spawn_blocking(move || match filters::compile_to_file(epoch, &specs, &out_path) {
        Ok(c) => match filters::load(&out_path, c.epoch) {
            Ok(_) => json!({ "ok": true, "epoch": c.epoch, "bytes": c.bytes, "ms": c.ms }),
            Err(e) => serde_json::from_str(&e.to_json()).unwrap_or_else(|_| json!({ "ok": false })),
        },
        Err(e) => serde_json::from_str(&e.to_json()).unwrap_or_else(|_| json!({ "ok": false })),
    })
    .await
    .map_err(|e| format!("{e}"))
}
