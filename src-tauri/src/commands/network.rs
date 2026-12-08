use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use futures::StreamExt;
use ring::signature::{UnparsedPublicKey, ECDSA_P256_SHA256_ASN1};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, State};
use tokio::sync::oneshot;

use crate::state::AppState;

const SUBTITLE_HASH_CHUNK: usize = 65536;
const SUBTITLE_MIN_SIZE: u64 = 131072;
const SUBTITLE_MAX_ZIP_ENTRIES: usize = 200;
const SUBTITLE_MAX_ENTRY_BYTES: u64 = 5 * 1024 * 1024;
const SUBTITLE_MAX_TOTAL_BYTES: u64 = 20 * 1024 * 1024;

/// Embedded ECDSA P-256 SPKI DER public key for `lists/sources.json` verification.
const LISTS_PUBLIC_KEY_SPKI_B64: &str =
    "MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEo/K39XPtsV9ze1Vt0q7OZ7w76SEZ+3KYLjJeCQp50nOqv/CFj9pS+g3b/+oxWs+ExRF3KnA8OThbi3cJJZzJ0g==";

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HttpFetchRequest {
    pub url: String,
    #[serde(default = "default_get")]
    pub method: String,
    #[serde(default)]
    pub headers: HashMap<String, String>,
    pub body: Option<String>,
    pub timeout_ms: Option<u64>,
    #[serde(default)]
    pub binary: bool,
}

fn default_get() -> String {
    "GET".to_string()
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HttpFetchResponse {
    pub ok: bool,
    pub status: u16,
    pub url: String,
    pub headers: HashMap<String, String>,
    pub text: Option<String>,
    pub body_base64: Option<String>,
    pub error: Option<String>,
}

#[tauri::command]
pub async fn http_fetch(
    state: State<'_, Arc<AppState>>,
    req: HttpFetchRequest,
) -> Result<HttpFetchResponse, String> {
    let method = reqwest::Method::from_bytes(req.method.trim().to_ascii_uppercase().as_bytes())
        .unwrap_or(reqwest::Method::GET);

    let mut builder = state.http.request(method, &req.url);
    if let Some(ms) = req.timeout_ms {
        builder = builder.timeout(Duration::from_millis(ms.clamp(1000, 120_000)));
    }
    for (k, v) in &req.headers {
        builder = builder.header(k, v);
    }
    if let Some(b) = req.body {
        builder = builder.body(b);
    }

    match builder.send().await {
        Ok(resp) => {
            let status = resp.status().as_u16();
            let ok = resp.status().is_success();
            let final_url = resp.url().to_string();
            let mut hdrs = HashMap::new();
            for (k, v) in resp.headers() {
                if let Ok(s) = v.to_str() {
                    hdrs.insert(k.as_str().to_ascii_lowercase(), s.to_string());
                }
            }
            match resp.bytes().await {
                Ok(bytes) => {
                    let (text, body_base64) = if req.binary {
                        (None, Some(B64.encode(&bytes)))
                    } else {
                        (Some(String::from_utf8_lossy(&bytes).into_owned()), None)
                    };
                    Ok(HttpFetchResponse {
                        ok,
                        status,
                        url: final_url,
                        headers: hdrs,
                        text,
                        body_base64,
                        error: None,
                    })
                }
                Err(e) => Ok(HttpFetchResponse {
                    ok: false,
                    status,
                    url: final_url,
                    headers: hdrs,
                    text: None,
                    body_base64: None,
                    error: Some(e.to_string()),
                }),
            }
        }
        Err(e) => Ok(HttpFetchResponse {
            ok: false,
            status: 0,
            url: req.url,
            headers: HashMap::new(),
            text: None,
            body_base64: None,
            error: Some(e.to_string()),
        }),
    }
}

#[tauri::command]
pub async fn openrouter_stream(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    stream_id: String,
    url: String,
    api_key: String,
    payload: Value,
) -> Result<Value, String> {
    let (tx, rx) = oneshot::channel::<()>();
    state.assistant_cancels.lock().insert(stream_id.clone(), tx);

    let client = state.http.clone();
    let app_clone = app.clone();
    let state_clone = state.inner().clone();
    let sid = stream_id.clone();

    tokio::spawn(async move {
        let send_fut = client
            .post(&url)
            .header("Authorization", format!("Bearer {api_key}"))
            .header("Content-Type", "application/json")
            .header("HTTP-Referer", "https://github.com/shashi-nellivalasa/ndm")
            .header("X-Title", "NDM")
            .json(&payload)
            .send();

        tokio::select! {
            _ = rx => {
                let _ = app_clone.emit("maglev://assistant-sse", json!({ "streamId": sid, "kind": "aborted" }));
            }
            res = send_fut => {
                match res {
                    Err(e) => {
                        let _ = app_clone.emit("maglev://assistant-sse", json!({
                            "streamId": sid, "kind": "error", "status": 0, "message": e.to_string()
                        }));
                    }
                    Ok(resp) => {
                        let status = resp.status().as_u16();
                        if !resp.status().is_success() {
                            let body = resp.text().await.unwrap_or_default();
                            let _ = app_clone.emit("maglev://assistant-sse", json!({
                                "streamId": sid, "kind": "error", "status": status, "message": body
                            }));
                        } else {
                            let mut stream = resp.bytes_stream();
                            let mut buf = String::new();
                            while let Some(chunk) = stream.next().await {
                                match chunk {
                                    Ok(b) => {
                                        buf.push_str(&String::from_utf8_lossy(&b));
                                        while let Some(pos) = buf.find('\n') {
                                            let line = buf[..pos].trim_end_matches('\r').to_string();
                                            buf.drain(..=pos);
                                            if !line.is_empty() {
                                                let _ = app_clone.emit("maglev://assistant-sse", json!({
                                                    "streamId": sid, "kind": "line", "line": line
                                                }));
                                            }
                                        }
                                    }
                                    Err(e) => {
                                        let _ = app_clone.emit("maglev://assistant-sse", json!({
                                            "streamId": sid, "kind": "error", "status": status, "message": e.to_string()
                                        }));
                                        break;
                                    }
                                }
                            }
                            if !buf.trim().is_empty() {
                                let _ = app_clone.emit("maglev://assistant-sse", json!({
                                    "streamId": sid, "kind": "line", "line": buf.trim()
                                }));
                            }
                            let _ = app_clone.emit("maglev://assistant-sse", json!({ "streamId": sid, "kind": "done" }));
                        }
                    }
                }
            }
        }
        state_clone.assistant_cancels.lock().remove(&sid);
    });

    Ok(json!({ "ok": true, "streamId": stream_id }))
}

#[tauri::command]
pub fn openrouter_cancel(state: State<'_, Arc<AppState>>, stream_id: String) -> bool {
    if let Some(tx) = state.assistant_cancels.lock().remove(&stream_id) {
        let _ = tx.send(());
        true
    } else {
        false
    }
}

// ---- Subtitles native helpers ----

fn sum_le_words(chunk: &[u8]) -> u64 {
    let mut sum = 0u64;
    for b in chunk.chunks_exact(8) {
        sum = sum.wrapping_add(u64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]));
    }
    sum
}

pub fn compute_opensubtitles_hash(size: u64, head: &[u8], tail: &[u8]) -> String {
    let h = size
        .wrapping_add(sum_le_words(head))
        .wrapping_add(sum_le_words(tail));
    format!("{h:016x}")
}

#[tauri::command]
pub async fn subtitle_hash(path: String) -> Result<Value, String> {
    tokio::task::spawn_blocking(move || {
        let clean = path.strip_prefix("file://").unwrap_or(&path);
        let p = Path::new(clean);
        if !p.is_file() {
            return json!({ "ok": false, "code": "NOT_FOUND", "message": "The video was not found" });
        }
        let mut f = match File::open(p) {
            Ok(f) => f,
            Err(e) => return json!({ "ok": false, "code": "IO", "message": e.to_string() }),
        };
        let len = match f.metadata() {
            Ok(m) => m.len(),
            Err(e) => return json!({ "ok": false, "code": "IO", "message": e.to_string() }),
        };
        if len < SUBTITLE_MIN_SIZE {
            return json!({ "ok": false, "code": "FILE_TOO_SMALL", "message": "Video file is too small to hash" });
        }
        let mut head = vec![0u8; SUBTITLE_HASH_CHUNK];
        let mut tail = vec![0u8; SUBTITLE_HASH_CHUNK];
        if let Err(e) = f.read_exact(&mut head) {
            return json!({ "ok": false, "code": "IO", "message": e.to_string() });
        }
        if let Err(e) = f.seek(SeekFrom::Start(len - SUBTITLE_HASH_CHUNK as u64)) {
            return json!({ "ok": false, "code": "IO", "message": e.to_string() });
        }
        if let Err(e) = f.read_exact(&mut tail) {
            return json!({ "ok": false, "code": "IO", "message": e.to_string() });
        }
        let hash = compute_opensubtitles_hash(len, &head, &tail);
        json!({ "ok": true, "hash": hash, "bytes": len })
    })
    .await
    .map_err(|e| format!("{e}"))
}

fn valid_subtitle_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains('\0')
        && name.len() <= 255
}

#[tauri::command]
pub async fn save_subtitle(
    video_path: String,
    file_name: String,
    base64_data: String,
    replace: bool,
) -> Result<Value, String> {
    tokio::task::spawn_blocking(move || {
        if !valid_subtitle_name(&file_name) {
            return json!({ "ok": false, "code": "CANT_WRITE", "message": "That file name can't be used" });
        }
        let Ok(bytes) = B64.decode(base64_data.trim()) else {
            return json!({ "ok": false, "code": "CANT_WRITE", "message": "Invalid subtitle data" });
        };
        let clean = video_path.strip_prefix("file://").unwrap_or(&video_path);
        let parent = Path::new(clean)
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new(clean));
        let dest = parent.join(&file_name);
        if dest.exists() && !replace {
            return json!({ "ok": false, "code": "NAME_TAKEN", "message": "A subtitle file with that name already exists" });
        }
        let tmp = parent.join(format!(".maglev-{}.tmp", std::process::id()));
        let write_res = (|| -> std::io::Result<()> {
            let mut f = OpenOptions::new().write(true).create(true).truncate(true).open(&tmp)?;
            f.write_all(&bytes)?;
            f.sync_all()?;
            std::fs::rename(&tmp, &dest)?;
            Ok(())
        })();
        match write_res {
            Ok(()) => {
                let actual = std::fs::metadata(&dest).map(|m| m.len()).unwrap_or(0);
                if actual != bytes.len() as u64 {
                    return json!({ "ok": false, "code": "VERIFY_FAILED", "message": "Written subtitle size didn't match" });
                }
                json!({ "ok": true, "path": dest.to_string_lossy() })
            }
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                json!({ "ok": false, "code": "CANT_WRITE", "message": e.to_string() })
            }
        }
    })
    .await
    .map_err(|e| format!("{e}"))
}

#[tauri::command]
pub async fn unzip_subtitles(base64_zip: String) -> Result<Value, String> {
    tokio::task::spawn_blocking(move || {
        let Ok(raw) = B64.decode(base64_zip.trim()) else {
            return json!({ "ok": true, "entries": [] });
        };
        let cursor = std::io::Cursor::new(raw);
        let Ok(mut archive) = zip::ZipArchive::new(cursor) else {
            return json!({ "ok": true, "entries": [] });
        };
        if archive.len() > SUBTITLE_MAX_ZIP_ENTRIES {
            return json!({ "ok": false, "code": "ARCHIVE_UNSAFE", "message": "Zip archive has too many entries" });
        }
        let mut total_bytes: u64 = 0;
        let mut entries = Vec::new();
        for i in 0..archive.len() {
            let Ok(mut entry) = archive.by_index(i) else {
                return json!({ "ok": false, "code": "ARCHIVE_UNSAFE", "message": "Corrupt zip entry" });
            };
            if entry.is_dir() {
                continue;
            }
            if entry.size() > SUBTITLE_MAX_ENTRY_BYTES {
                return json!({ "ok": false, "code": "ARCHIVE_UNSAFE", "message": "Zip entry exceeds 5 MB limit" });
            }
            let base_name = Path::new(entry.name())
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_string();
            let lower = base_name.to_ascii_lowercase();
            let is_sub = lower.ends_with(".srt")
                || lower.ends_with(".ass")
                || lower.ends_with(".ssa")
                || lower.ends_with(".vtt");
            if !is_sub {
                continue;
            }
            let mut buf = Vec::new();
            let mut limited = (&mut entry).take(SUBTITLE_MAX_ENTRY_BYTES + 1);
            if limited.read_to_end(&mut buf).is_err() || buf.len() as u64 > SUBTITLE_MAX_ENTRY_BYTES {
                return json!({ "ok": false, "code": "ARCHIVE_UNSAFE", "message": "Zip entry exceeds uncompressed limit" });
            }
            total_bytes = total_bytes.saturating_add(buf.len() as u64);
            if total_bytes > SUBTITLE_MAX_TOTAL_BYTES {
                return json!({ "ok": false, "code": "ARCHIVE_UNSAFE", "message": "Zip exceeds total size limit" });
            }
            entries.push(json!({ "name": base_name, "base64": B64.encode(&buf) }));
        }
        json!({ "ok": true, "entries": entries })
    })
    .await
    .map_err(|e| format!("{e}"))
}

#[tauri::command]
pub fn verify_list_signature(body: String, sig_b64: String) -> bool {
    let Ok(spki) = B64.decode(LISTS_PUBLIC_KEY_SPKI_B64) else {
        return false;
    };
    // SubjectPublicKeyInfo for P-256 uncompressed key has a 26-byte ASN.1 prefix before the 65-byte point.
    if spki.len() != 91 {
        return false;
    }
    let Ok(sig) = B64.decode(sig_b64.trim()) else {
        return false;
    };
    let pub_key = UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, &spki[26..]);
    pub_key.verify(body.as_bytes(), &sig).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subtitle_hash_matches_maglev_shared_vector() {
        let size = 200_000usize;
        let data: Vec<u8> = (0..size).map(|i| ((i * 31 + 7) & 0xff) as u8).collect();
        let got = compute_opensubtitles_hash(
            size as u64,
            &data[..SUBTITLE_HASH_CHUNK],
            &data[size - SUBTITLE_HASH_CHUNK..],
        );
        assert_eq!(got, "5f9fe02060a3cd40");
    }
}
