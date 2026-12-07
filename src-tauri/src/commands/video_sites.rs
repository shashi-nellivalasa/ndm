use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::{AppHandle, State};
#[cfg(not(target_os = "android"))]
use tauri::Emitter;
#[cfg(not(target_os = "android"))]
use tokio::sync::oneshot;

use crate::state::AppState;

const MAX_COOKIES_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct VideoSitesMeta {
    version: Option<String>,
    last_check_at: Option<i64>,
    auto_update: bool,
    mobile_data: bool,
    cookies_imported_at: Option<i64>,
    cookies_count: usize,
    cookies_sites: Vec<String>,
    #[serde(default)]
    sites: Vec<String>,
    #[serde(default)]
    declined_sites: Vec<String>,
}

#[cfg(not(target_os = "android"))]
fn bin_dir(state: &AppState) -> PathBuf {
    let d = state.data_dir.join("bin");
    let _ = std::fs::create_dir_all(&d);
    d
}

fn cookies_file_path(state: &AppState) -> PathBuf {
    state.data_dir.join("cookies.txt")
}

fn meta_path(state: &AppState) -> PathBuf {
    state.data_dir.join("video-sites.json")
}

fn load_meta(state: &AppState) -> VideoSitesMeta {
    std::fs::read(meta_path(state))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn save_meta(state: &AppState, meta: &VideoSitesMeta) {
    let _ = crate::state::write_json_atomic(&meta_path(state), meta);
}

#[cfg(not(target_os = "android"))]
fn find_ytdlp(state: &AppState) -> Option<PathBuf> {
    let exe_name = if cfg!(windows) { "yt-dlp.exe" } else { "yt-dlp" };
    let local = bin_dir(state).join(exe_name);
    if local.is_file() {
        return Some(local);
    }
    which_on_path(exe_name)
}

#[cfg(not(target_os = "android"))]
fn find_ffmpeg(state: &AppState) -> Option<PathBuf> {
    let exe_name = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
    let local = bin_dir(state).join(exe_name);
    if local.is_file() {
        return Some(local);
    }
    which_on_path(exe_name)
}

#[cfg(not(target_os = "android"))]
fn which_on_path(bin: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(bin);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

#[cfg(not(target_os = "android"))]
fn classify_ytdlp_error(stderr: &str) -> (&'static str, String) {
    let lower = stderr.to_ascii_lowercase();
    if lower.contains("unsupported url") {
        return ("SITE_NOT_SUPPORTED", "This site isn't supported yet.".to_string());
    }
    if lower.contains("sign in") || lower.contains("login") || lower.contains("cookies") || lower.contains("members-only") {
        return ("SITE_NEEDS_LOGIN", "Sign in to download this video.".to_string());
    }
    if lower.contains("private video") {
        return ("SITE_PROTECTED", "This video is private.".to_string());
    }
    if lower.contains("live event") || lower.contains("is live") {
        return ("SITE_STREAM_ONLY", "Live streams can't be downloaded.".to_string());
    }
    if lower.contains("premieres in") || lower.contains("upcoming") {
        return ("SITE_UPCOMING", "This video hasn't started yet.".to_string());
    }
    if lower.contains("429") || lower.contains("rate limit") || lower.contains("too many requests") {
        return ("SITE_RATE_LIMITED", "The site asked us to slow down. Try again shortly.".to_string());
    }
    if lower.contains("video unavailable") || lower.contains("not available") || lower.contains("removed") {
        return ("SITE_UNAVAILABLE", "This video isn't available anymore.".to_string());
    }
    if lower.contains("no video formats") {
        return ("SITE_NO_FORMAT", "No downloadable video format was found.".to_string());
    }
    if lower.contains("timed out") || lower.contains("network") || lower.contains("connection") {
        return ("NETWORK", "Couldn't reach the video site.".to_string());
    }
    ("SITE_FAILED", stderr.lines().next().unwrap_or("Couldn't read video info.").to_string())
}

#[cfg(not(target_os = "android"))]
async fn run_ytdlp_json(
    state: &Arc<AppState>,
    url: &str,
    read_id: Option<&str>,
    extra_args: &[&str],
    sign_in: &str,
) -> Value {
    let Some(ytdlp) = find_ytdlp(state) else {
        return json!({
            "ok": false,
            "code": "VIDEO_SITES_UNAVAILABLE",
            "message": "yt-dlp isn't installed yet. Install it in Settings -> Video sites."
        });
    };

    let mut cmd = tokio::process::Command::new(&ytdlp);
    cmd.args(["--dump-single-json", "--no-warnings", "--no-call-home"]);
    for a in extra_args {
        cmd.arg(a);
    }

    let mut sign_in_used = false;
    let cookies = cookies_file_path(state);
    if sign_in != "off" && cookies.is_file() {
        cmd.arg("--cookies").arg(&cookies);
        sign_in_used = true;
    }
    cmd.arg(url);
    cmd.stdout(std::process::Stdio::piped());
    cmd.stderr(std::process::Stdio::piped());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let Ok(mut child) = cmd.spawn() else {
        return json!({ "ok": false, "code": "VIDEO_SITES_UNAVAILABLE", "message": "Failed to start yt-dlp." });
    };

    let mut rx_opt = None;
    if let Some(id) = read_id {
        let (tx, rx) = oneshot::channel::<()>();
        state.video_cancels.lock().insert(id.to_string(), tx);
        rx_opt = Some((id.to_string(), rx));
    }

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let wait_fut = async {
        use tokio::io::AsyncReadExt;
        let mut out_buf = Vec::new();
        let mut err_buf = Vec::new();
        if let Some(mut so) = stdout_pipe {
            let _ = so.read_to_end(&mut out_buf).await;
        }
        if let Some(mut se) = stderr_pipe {
            let _ = se.read_to_end(&mut err_buf).await;
        }
        let status = child.wait().await;
        (status, out_buf, err_buf)
    };

    let outcome = if let Some((id, rx)) = rx_opt {
        let res = tokio::select! {
            _ = rx => {
                let _ = child.kill().await;
                Err("CANCELLED")
            }
            done = tokio::time::timeout(std::time::Duration::from_secs(180), wait_fut) => {
                match done {
                    Ok(v) => Ok(v),
                    Err(_) => {
                        let _ = child.kill().await;
                        Err("READ_TIMEOUT")
                    }
                }
            }
        };
        state.video_cancels.lock().remove(&id);
        res
    } else {
        match tokio::time::timeout(std::time::Duration::from_secs(180), wait_fut).await {
            Ok(v) => Ok(v),
            Err(_) => {
                let _ = child.kill().await;
                Err("READ_TIMEOUT")
            }
        }
    };

    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);

    match outcome {
        Err("CANCELLED") => json!({ "ok": false, "code": "CANCELLED", "message": "Cancelled." }),
        Err(_) => json!({ "ok": false, "code": "READ_TIMEOUT", "message": "Timed out reading video info." }),
        Ok((status, out, err)) => {
            let ok_exit = status.map(|s| s.success()).unwrap_or(false);
            if ok_exit && !out.is_empty() {
                let json_str = String::from_utf8_lossy(&out).into_owned();
                let site = url::Url::parse(url)
                    .ok()
                    .and_then(|u| u.host_str().map(str::to_string))
                    .unwrap_or_default();
                json!({
                    "ok": true,
                    "json": json_str,
                    "readAt": now_ms,
                    "signIn": {
                        "used": sign_in_used,
                        "site": site,
                        "source": if sign_in_used { Value::String("file".to_string()) } else { Value::Null },
                        "stale": false
                    }
                })
            } else {
                let stderr = String::from_utf8_lossy(&err);
                let (code, msg) = classify_ytdlp_error(&stderr);
                json!({ "ok": false, "code": code, "message": msg })
            }
        }
    }
}

#[cfg(target_os = "android")]
async fn run_ytdlp_json(
    _state: &Arc<AppState>,
    _url: &str,
    _read_id: Option<&str>,
    _extra_args: &[&str],
    _sign_in: &str,
) -> Value {
    json!({
        "ok": false,
        "code": "VIDEO_SITES_UNAVAILABLE",
        "message": "Video sites require the Android yt-dlp bridge plugin on mobile."
    })
}

#[tauri::command]
pub async fn video_sites_resolve(
    state: State<'_, Arc<AppState>>,
    url: String,
    read_id: Option<String>,
    sign_in: Option<String>,
) -> Result<Value, String> {
    let s = state.inner().clone();
    Ok(run_ytdlp_json(
        &s,
        &url,
        read_id.as_deref(),
        &["--no-playlist"],
        sign_in.as_deref().unwrap_or("auto"),
    )
    .await)
}

#[tauri::command]
pub async fn video_sites_resolve_playlist(
    state: State<'_, Arc<AppState>>,
    url: String,
    start: Option<u32>,
    read_id: Option<String>,
    sign_in: Option<String>,
) -> Result<Value, String> {
    let s = state.inner().clone();
    let start_idx = start.unwrap_or(1).max(1);
    let end_idx = start_idx.saturating_add(99);
    let range = format!("{start_idx}:{end_idx}");
    Ok(run_ytdlp_json(
        &s,
        &url,
        read_id.as_deref(),
        &["--flat-playlist", "--playlist-items", &range],
        sign_in.as_deref().unwrap_or("auto"),
    )
    .await)
}

#[tauri::command]
pub fn video_sites_cancel(state: State<'_, Arc<AppState>>, read_id: String) -> Value {
    let killed = if let Some(tx) = state.video_cancels.lock().remove(&read_id) {
        let _ = tx.send(());
        true
    } else {
        false
    };
    json!({ "ok": true, "killed": killed })
}

#[tauri::command]
pub async fn video_sites_status(state: State<'_, Arc<AppState>>) -> Result<Value, String> {
    #[cfg(not(target_os = "android"))]
    {
        let mut meta = load_meta(&state);
        if let Some(ytdlp) = find_ytdlp(&state) {
            if let Ok(out) = tokio::process::Command::new(&ytdlp).arg("--version").output().await {
                if out.status.success() {
                    let v = String::from_utf8_lossy(&out.stdout).trim().to_string();
                    if !v.is_empty() {
                        meta.version = Some(v);
                    }
                }
            }
        }
        let has_ffmpeg = find_ffmpeg(&state).is_some();
        return Ok(json!({
            "version": meta.version,
            "lastCheckAt": meta.last_check_at,
            "ffmpegAvailable": has_ffmpeg,
            "ytdlpAvailable": meta.version.is_some()
        }));
    }
    #[cfg(target_os = "android")]
    {
        let meta = load_meta(&state);
        Ok(json!({
            "version": meta.version,
            "lastCheckAt": meta.last_check_at,
            "ffmpegAvailable": false,
            "ytdlpAvailable": false
        }))
    }
}

#[tauri::command]
pub async fn video_sites_update(state: State<'_, Arc<AppState>>) -> Result<Value, String> {
    #[cfg(target_os = "android")]
    {
        let _ = state;
        return Ok(json!({ "ok": true, "status": "failed", "version": null }));
    }
    #[cfg(not(target_os = "android"))]
    {
        let asset_name = if cfg!(target_os = "windows") {
            "yt-dlp.exe"
        } else if cfg!(target_os = "macos") {
            "yt-dlp_macos"
        } else {
            "yt-dlp_linux"
        };
        let dl_url = format!("https://github.com/yt-dlp/yt-dlp/releases/latest/download/{asset_name}");
        let resp = match state.http.get(&dl_url).send().await {
            Ok(r) if r.status().is_success() => r,
            _ => return Ok(json!({ "ok": true, "status": "failed", "version": null })),
        };
        let Ok(bytes) = resp.bytes().await else {
            return Ok(json!({ "ok": true, "status": "failed", "version": null }));
        };
        let target_name = if cfg!(windows) { "yt-dlp.exe" } else { "yt-dlp" };
        let dest = bin_dir(&state).join(target_name);
        let tmp = bin_dir(&state).join(format!("{target_name}.tmp"));
        if std::fs::write(&tmp, &bytes).is_err() {
            let _ = std::fs::remove_file(&tmp);
            return Ok(json!({ "ok": true, "status": "failed", "version": null }));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755));
        }
        if std::fs::rename(&tmp, &dest).is_err() {
            let _ = std::fs::remove_file(&tmp);
            return Ok(json!({ "ok": true, "status": "failed", "version": null }));
        }
        let ver = tokio::process::Command::new(&dest)
            .arg("--version")
            .output()
            .await
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
        let mut meta = load_meta(&state);
        meta.version = ver.clone();
        meta.last_check_at = Some(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0),
        );
        save_meta(&state, &meta);
        Ok(json!({ "ok": true, "status": "updated", "version": ver }))
    }
}

#[tauri::command]
pub async fn video_sites_download(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    url: String,
    format_spec: String,
    output_dir: Option<String>,
    audio_format: Option<String>,
    title: Option<String>,
) -> Result<Value, String> {
    #[cfg(target_os = "android")]
    {
        let _ = (app, state, url, format_spec, output_dir, audio_format, title);
        return Ok(json!({ "ok": false, "code": "VIDEO_SITES_UNAVAILABLE", "message": "Not available on Android yet." }));
    }
    #[cfg(not(target_os = "android"))]
    {
        let Some(ytdlp) = find_ytdlp(&state) else {
            return Ok(json!({ "ok": false, "code": "VIDEO_SITES_UNAVAILABLE", "message": "yt-dlp isn't installed." }));
        };
        let target_dir = output_dir
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| state.default_download_dir.lock().clone());
        let _ = std::fs::create_dir_all(&target_dir);
        let ffmpeg = find_ffmpeg(&state);
        let cookies = cookies_file_path(&state);
        let job_id = format!(
            "vs-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0)
        );
        let job_id_ret = job_id.clone();
        let template = target_dir.join("%(title).120B.%(ext)s").to_string_lossy().into_owned();

        tokio::spawn(async move {
            let mut cmd = tokio::process::Command::new(&ytdlp);
            cmd.args(["-f", &format_spec, "-o", &template, "--no-playlist", "--newline"]);
            if let Some(ff) = ffmpeg {
                if let Some(parent) = ff.parent() {
                    cmd.arg("--ffmpeg-location").arg(parent);
                }
            }
            if let Some(af) = audio_format.filter(|s| !s.is_empty()) {
                cmd.args(["-x", "--audio-format", &af]);
            }
            if cookies.is_file() {
                cmd.arg("--cookies").arg(&cookies);
            }
            cmd.arg(&url);

            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x08000000);
            }

            let status = cmd.status().await;
            let ok = status.map(|s| s.success()).unwrap_or(false);
            let _ = app.emit(
                "maglev://video-job-done",
                json!({ "id": job_id, "url": url, "title": title, "ok": ok }),
            );
        });

        Ok(json!({ "ok": true, "id": job_id_ret }))
    }
}

#[tauri::command]
pub fn sign_in_import_cookies(state: State<'_, Arc<AppState>>, file_path: String) -> Value {
    let p = Path::new(file_path.trim());
    let Ok(bytes) = std::fs::read(p) else {
        return json!({ "ok": false, "code": "COOKIES_FILE_UNREADABLE", "message": "Couldn't read that cookies file." });
    };
    if bytes.len() > MAX_COOKIES_BYTES {
        return json!({ "ok": false, "code": "COOKIES_FILE_TOO_BIG", "message": "That cookies file is too big (2 MB max)." });
    }
    let text = String::from_utf8_lossy(&bytes);
    let trimmed = text.trim_start();
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        return json!({ "ok": false, "code": "COOKIES_FILE_JSON", "message": "That looks like JSON. Export cookies in Netscape cookies.txt format." });
    }
    if !trimmed.starts_with("# Netscape HTTP Cookie File") && !trimmed.starts_with("# HTTP Cookie File") {
        return json!({ "ok": false, "code": "COOKIES_FILE_NOT_NETSCAPE", "message": "That doesn't look like a Netscape cookies.txt file." });
    }
    let mut sites = HashSet::new();
    let mut cookies = 0usize;
    let mut skipped = 0usize;
    for line in text.lines() {
        let l = line.trim();
        if l.is_empty() || l.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = l.split('\t').collect();
        if cols.len() >= 7 {
            let domain = cols[0].trim_start_matches('.').to_ascii_lowercase();
            if !domain.is_empty() {
                sites.insert(domain);
                cookies += 1;
            } else {
                skipped += 1;
            }
        } else {
            skipped += 1;
        }
    }
    if cookies == 0 {
        return json!({ "ok": false, "code": "COOKIES_FILE_EMPTY", "message": "No cookies were found in that file." });
    }
    if std::fs::write(cookies_file_path(&state), &bytes).is_err() {
        return json!({ "ok": false, "code": "COOKIES_FILE_UNREADABLE", "message": "Couldn't store the cookies file." });
    }
    let mut sorted_sites: Vec<String> = sites.into_iter().collect();
    sorted_sites.sort();
    let mut meta = load_meta(&state);
    meta.cookies_imported_at = Some(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0),
    );
    meta.cookies_count = cookies;
    meta.cookies_sites = sorted_sites.clone();
    save_meta(&state, &meta);
    json!({ "ok": true, "sites": sorted_sites, "cookies": cookies, "skipped": skipped })
}

#[tauri::command]
pub fn sign_in_remove_cookies(state: State<'_, Arc<AppState>>) -> Value {
    let _ = std::fs::remove_file(cookies_file_path(&state));
    let mut meta = load_meta(&state);
    meta.cookies_imported_at = None;
    meta.cookies_count = 0;
    meta.cookies_sites.clear();
    save_meta(&state, &meta);
    json!({ "ok": true })
}

#[tauri::command]
pub fn sign_in_sites(state: State<'_, Arc<AppState>>) -> Value {
    let meta = load_meta(&state);
    let file = meta.cookies_imported_at.map(|at| {
        json!({
            "importedAt": at,
            "sites": meta.cookies_sites,
            "cookies": meta.cookies_count,
            "unreadable": !cookies_file_path(&state).is_file()
        })
    });
    let sites: Vec<Value> = meta
        .sites
        .iter()
        .map(|s| json!({ "site": s, "status": if meta.cookies_sites.iter().any(|cs| cs.ends_with(s)) { "file" } else { "notSignedIn" }, "addedAt": 0 }))
        .collect();
    json!({ "ok": true, "sites": sites, "file": file })
}
