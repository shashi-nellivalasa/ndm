use std::sync::Arc;

use maglev_core::filters;
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, State};

use crate::state::{BrowserTabInfo, AppState};

#[cfg(desktop)]
use tauri::{
    webview::{DownloadEvent, NewWindowResponse, PageLoadEvent, WebviewBuilder},
    LogicalPosition, LogicalSize, Manager, WebviewUrl,
};

#[cfg(desktop)]
const MEDIA_EXTENSIONS: &[&str] = &[
    ".m3u8", ".mpd", ".mp4", ".mkv", ".webm", ".mov", ".m4v", ".avi", ".ts",
    ".mp3", ".m4a", ".aac", ".opus", ".ogg", ".flac", ".wav",
    ".zip", ".rar", ".7z", ".tar", ".gz", ".iso", ".apk", ".exe", ".msi", ".dmg", ".torrent",
];

#[cfg(desktop)]
fn looks_like_media_or_download(url: &str) -> Option<&'static str> {
    let lower = url.to_ascii_lowercase();
    let path_only = lower.split('?').next().unwrap_or(&lower);
    if path_only.ends_with(".m3u8") || lower.contains(".m3u8?") {
        return Some("hls");
    }
    if path_only.ends_with(".mpd") || lower.contains(".mpd?") {
        return Some("dash");
    }
    if path_only.ends_with(".torrent") || lower.starts_with("magnet:") {
        return Some("torrent");
    }
    for ext in MEDIA_EXTENSIONS {
        if path_only.ends_with(ext) {
            return Some("media");
        }
    }
    None
}

#[cfg(desktop)]
fn sniffer_init_script() -> &'static str {
    r#"
(function() {
  if (window.__maglevInjected) return;
  window.__maglevInjected = true;
  const seen = new Set();
  function report(url, kind, mime) {
    if (!url || typeof url !== 'string') return;
    if (url.startsWith('blob:') || url.startsWith('data:')) return;
    const key = kind + '|' + url;
    if (seen.has(key)) return;
    seen.add(key);
    try {
      const q = 'maglev-sniff://found?url=' + encodeURIComponent(url) +
        '&kind=' + encodeURIComponent(kind || 'media') +
        '&mime=' + encodeURIComponent(mime || '') +
        '&page=' + encodeURIComponent(location.href);
      fetch(q).catch(() => {});
    } catch (_) {}
  }
  function classify(u) {
    if (!u || typeof u !== 'string') return null;
    const low = u.toLowerCase().split('?')[0];
    if (low.endsWith('.m3u8') || u.toLowerCase().includes('.m3u8?')) return 'hls';
    if (low.endsWith('.mpd') || u.toLowerCase().includes('.mpd?')) return 'dash';
    if (/\.(mp4|mkv|webm|mov|m4v|mp3|m4a|opus|ogg|flac|aac)$/i.test(low)) return 'media';
    return null;
  }
  const origFetch = window.fetch;
  if (typeof origFetch === 'function') {
    window.fetch = function(input, init) {
      try {
        const u = typeof input === 'string' ? input : (input && input.url);
        const k = classify(u);
        if (k) report(u, k, '');
      } catch (_) {}
      return origFetch.apply(this, arguments);
    };
  }
  const origOpen = XMLHttpRequest.prototype.open;
  XMLHttpRequest.prototype.open = function(method, url) {
    try {
      const k = classify(String(url));
      if (k) report(String(url), k, '');
    } catch (_) {}
    return origOpen.apply(this, arguments);
  };
  function scanMedia() {
    document.querySelectorAll('video, audio, source').forEach((el) => {
      const src = el.currentSrc || el.src || el.getAttribute('src');
      if (src) {
        const k = classify(src) || 'media';
        report(src, k, el.getAttribute('type') || '');
      }
    });
  }
  const obs = new MutationObserver(() => scanMedia());
  if (document.documentElement) {
    obs.observe(document.documentElement, { childList: true, subtree: true, attributes: true, attributeFilter: ['src'] });
  }
  window.addEventListener('DOMContentLoaded', scanMedia);
})();
"#
}

#[cfg(desktop)]
fn build_cosmetic_script(url: &str) -> Option<String> {
    let cos = filters::cosmetic(url);
    if !cos.ready {
        return None;
    }
    let mut parts = Vec::new();
    if !cos.hide.is_empty() {
        let selectors = cos.hide.join(",");
        if let Ok(sel_json) = serde_json::to_string(&selectors) {
            parts.push(format!(
                "(function(){{var s=document.createElement('style');s.setAttribute('data-maglev','1');s.textContent={sel_json}+'{{display:none!important}}';(document.head||document.documentElement).appendChild(s);}})();"
            ));
        }
    }
    if !cos.script.is_empty() {
        parts.push(cos.script);
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("\n"))
    }
}

#[tauri::command]
pub async fn browser_open_tab(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    tab_id: String,
    url: String,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    is_private: bool,
) -> Result<Value, String> {
    let label = format!("browser-{tab_id}");
    {
        let mut br = state.browser.lock();
        br.bounds = (x, y, width, height);
        br.visible = true;
        br.active_tab_id = Some(tab_id.clone());
        br.tabs.insert(
            tab_id.clone(),
            BrowserTabInfo {
                id: tab_id.clone(),
                label: label.clone(),
                url: url.clone(),
                title: url.clone(),
                is_private,
            },
        );
    }

    #[cfg(desktop)]
    {
        let parsed = url::Url::parse(&url).map_err(|e| format!("Invalid URL: {e}"))?;
        if let Some(existing) = app.get_webview(&label) {
            let _ = existing.set_position(LogicalPosition::new(x, y));
            let _ = existing.set_size(LogicalSize::new(width.max(100.0), height.max(100.0)));
            let _ = existing.show();
            let _ = existing.navigate(parsed);
            return Ok(json!({ "ok": true, "label": label }));
        }

        let Some(main_win) = app.get_window("main") else {
            return Err("Main window unavailable".to_string());
        };

        let app_nav = app.clone();
        let state_nav = state.inner().clone();
        let tid_nav = tab_id.clone();

        let app_load = app.clone();
        let state_load = state.inner().clone();
        let tid_load = tab_id.clone();

        let app_title = app.clone();
        let state_title = state.inner().clone();
        let tid_title = tab_id.clone();

        let app_dl = app.clone();
        let state_dl = state.inner().clone();
        let tid_dl = tab_id.clone();

        let app_pop = app.clone();
        let state_pop = state.inner().clone();
        let tid_pop = tab_id.clone();

        let builder = WebviewBuilder::new(&label, WebviewUrl::External(parsed))
            .initialization_script(sniffer_init_script())
            .on_navigation(move |nav_url| {
                let url_str = nav_url.as_str();
                if url_str.starts_with("maglev-sniff:") {
                    return false;
                }
                let source = state_nav
                    .browser
                    .lock()
                    .tabs
                    .get(&tid_nav)
                    .map(|t| t.url.clone())
                    .unwrap_or_default();
                if filters::check(url_str, &source, "document", "GET") == filters::BLOCK {
                    let mut br = state_nav.browser.lock();
                    br.blocked_count += 1;
                    let _ = app_nav.emit(
                        "maglev://browser-blocked",
                        json!({ "tabId": tid_nav, "url": url_str, "blockedCount": br.blocked_count }),
                    );
                    return false;
                }
                if let Some(kind) = looks_like_media_or_download(url_str) {
                    if kind == "torrent" {
                        let _ = app_nav.emit(
                            "maglev://browser-found",
                            json!({ "tabId": tid_nav, "url": url_str, "kind": kind, "pageUrl": source }),
                        );
                        return false;
                    }
                }
                true
            })
            .on_page_load(move |wv, payload| {
                let u = payload.url().to_string();
                let is_done = matches!(payload.event(), PageLoadEvent::Finished);
                if let Some(tab) = state_load.browser.lock().tabs.get_mut(&tid_load) {
                    tab.url = u.clone();
                }
                let _ = app_load.emit(
                    "maglev://browser-nav",
                    json!({ "tabId": tid_load, "url": u, "loading": !is_done }),
                );
                if is_done {
                    if let Some(script) = build_cosmetic_script(&u) {
                        let _ = wv.eval(&script);
                    }
                }
            })
            .on_document_title_changed(move |_wv, title| {
                if let Some(tab) = state_title.browser.lock().tabs.get_mut(&tid_title) {
                    tab.title = title.clone();
                }
                let _ = app_title.emit(
                    "maglev://browser-title",
                    json!({ "tabId": tid_title, "title": title }),
                );
            })
            .on_download(move |_wv, event| {
                if let DownloadEvent::Requested { url, .. } = event {
                    let page = state_dl
                        .browser
                        .lock()
                        .tabs
                        .get(&tid_dl)
                        .map(|t| t.url.clone())
                        .unwrap_or_default();
                    let _ = app_dl.emit(
                        "maglev://browser-found",
                        json!({ "tabId": tid_dl, "url": url.as_str(), "kind": "file", "pageUrl": page }),
                    );
                    return false;
                }
                true
            })
            .on_new_window(move |popup_url, _features| {
                let policy = state_pop.browser.lock().popup_policy.clone();
                if policy == "allow" {
                    let _ = app_pop.emit(
                        "maglev://browser-popup",
                        json!({ "tabId": tid_pop, "url": popup_url.as_str(), "action": "openTab" }),
                    );
                } else {
                    let _ = app_pop.emit(
                        "maglev://browser-popup",
                        json!({ "tabId": tid_pop, "url": popup_url.as_str(), "action": policy }),
                    );
                }
                NewWindowResponse::Deny
            });

        main_win
            .add_child(
                builder,
                LogicalPosition::new(x, y),
                LogicalSize::new(width.max(100.0), height.max(100.0)),
            )
            .map_err(|e| format!("Failed creating browser view: {e}"))?;
    }

    #[cfg(mobile)]
    {
        let _ = app.emit(
            "maglev://browser-nav",
            json!({ "tabId": tab_id, "url": url, "loading": false }),
        );
    }

    Ok(json!({ "ok": true, "label": label }))
}

#[tauri::command]
pub async fn browser_navigate(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    tab_id: String,
    url: String,
) -> Result<Value, String> {
    let rewritten = filters::rewrite(&url, &url).unwrap_or(url);
    let label = format!("browser-{tab_id}");
    if let Some(tab) = state.browser.lock().tabs.get_mut(&tab_id) {
        tab.url = rewritten.clone();
    }
    #[cfg(desktop)]
    if let Some(wv) = app.get_webview(&label) {
        let parsed = url::Url::parse(&rewritten).map_err(|e| format!("Invalid URL: {e}"))?;
        let _ = wv.navigate(parsed);
    }
    #[cfg(not(desktop))]
    let _ = (&app, &label);
    Ok(json!({ "ok": true, "url": rewritten }))
}

#[tauri::command]
pub async fn browser_set_bounds(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    tab_id: String,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    visible: bool,
) -> Result<Value, String> {
    {
        let mut br = state.browser.lock();
        br.bounds = (x, y, width, height);
        br.visible = visible;
    }
    #[cfg(desktop)]
    {
        let active_label = format!("browser-{tab_id}");
        let labels: Vec<String> = state
            .browser
            .lock()
            .tabs
            .values()
            .map(|t| t.label.clone())
            .collect();
        for lbl in labels {
            if let Some(wv) = app.get_webview(&lbl) {
                if visible && lbl == active_label && width > 40.0 && height > 40.0 {
                    let _ = wv.set_position(LogicalPosition::new(x, y));
                    let _ = wv.set_size(LogicalSize::new(width, height));
                    let _ = wv.show();
                } else {
                    let _ = wv.hide();
                }
            }
        }
    }
    #[cfg(not(desktop))]
    let _ = (&app, &tab_id);
    Ok(json!({ "ok": true }))
}

#[tauri::command]
pub async fn browser_close_tab(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    tab_id: String,
) -> Result<Value, String> {
    let removed = state.browser.lock().tabs.remove(&tab_id);
    #[cfg(desktop)]
    if let Some(tab) = removed {
        if let Some(wv) = app.get_webview(&tab.label) {
            let _ = wv.close();
        }
    }
    #[cfg(not(desktop))]
    let _ = (&app, &removed);
    Ok(json!({ "ok": true }))
}

#[tauri::command]
pub async fn browser_control(
    app: AppHandle,
    tab_id: String,
    action: String,
    query: Option<String>,
) -> Result<Value, String> {
    let label = format!("browser-{tab_id}");
    #[cfg(desktop)]
    if let Some(wv) = app.get_webview(&label) {
        match action.as_str() {
            "back" => {
                let _ = wv.eval("history.back()");
            }
            "forward" => {
                let _ = wv.eval("history.forward()");
            }
            "reload" => {
                let _ = wv.eval("location.reload()");
            }
            "stop" => {
                let _ = wv.eval("window.stop()");
            }
            "find" => {
                let q = serde_json::to_string(&query.unwrap_or_default()).unwrap_or_else(|_| "\"\"".to_string());
                let _ = wv.eval(&format!("window.find({q})"));
            }
            _ => {}
        }
    }
    #[cfg(not(desktop))]
    let _ = (&app, &label, &action, &query);
    Ok(json!({ "ok": true }))
}

#[tauri::command]
pub fn browser_set_prefs(
    state: State<'_, Arc<AppState>>,
    popup_policy: Option<String>,
    https_first: Option<bool>,
) -> Value {
    let mut br = state.browser.lock();
    if let Some(p) = popup_policy {
        br.popup_policy = p;
    }
    if let Some(h) = https_first {
        br.https_first = h;
    }
    json!({ "ok": true })
}
