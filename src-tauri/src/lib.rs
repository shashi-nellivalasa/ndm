pub mod commands;
pub mod state;

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use tauri::{AppHandle, Emitter, Manager};
use url::Url;

use state::AppState;

pub fn spawn_telemetry_loop(app: AppHandle, state: Arc<AppState>) {
    if state.telemetry_started.swap(true, Ordering::SeqCst) {
        return;
    }

    tauri::async_runtime::spawn(async move {
        let mut idle_ticks = 0u64;
        loop {
            let sleep_ms = if idle_ticks > 3 { 5000 } else { 1000 };
            tokio::time::sleep(Duration::from_millis(sleep_ms)).await;

            let Some(engine) = state.engine.lock().clone() else {
                idle_ticks += 1;
                continue;
            };

            let list_res = tokio::task::spawn_blocking(move || engine.list()).await;
            let Ok(Ok(payload)) = list_res else {
                idle_ticks += 1;
                continue;
            };

            let mut busy = false;
            if let Some(torrents) = payload.get("torrents").and_then(|v| v.as_array()) {
                let mut seen = state.seen_finished.lock();
                for t in torrents {
                    let id = t.get("id").and_then(|v| v.as_str()).unwrap_or("");
                    let name = t.get("name").and_then(|v| v.as_str()).unwrap_or("Torrent");
                    let finished = t.get("finished").and_then(|v| v.as_bool()).unwrap_or(false);
                    let st = t.get("state").and_then(|v| v.as_str()).unwrap_or("");
                    if matches!(st, "DOWNLOADING" | "CHECKING" | "INITIALIZING" | "MOVING") {
                        busy = true;
                    }
                    let was = seen.insert(id.to_string(), finished).unwrap_or(finished);
                    if !was && finished {
                        let _ = app.emit(
                            "maglev://torrent-completed",
                            serde_json::json!({ "id": id, "name": name }),
                        );
                    }
                }
            }
            if let Some(downloads) = payload.get("downloads").and_then(|v| v.as_array()) {
                for d in downloads {
                    let st = d.get("state").and_then(|v| v.as_str()).unwrap_or("");
                    if matches!(st, "downloading" | "resolving" | "verifying") {
                        busy = true;
                    }
                }
            }

            idle_ticks = if busy { 0 } else { idle_ticks.saturating_add(1) };
            let _ = app.emit("maglev://telemetry", &payload);
        }
    });
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_notification::init())
        .register_uri_scheme_protocol("maglev-sniff", |ctx, request| {
            let uri_str = request.uri().to_string();
            if let Ok(parsed) = Url::parse(&uri_str) {
                if parsed.host_str() == Some("found") || parsed.path().contains("found") {
                    let mut url_param = String::new();
                    let mut kind_param = String::from("media");
                    let mut mime_param = String::new();
                    let mut page_param = String::new();
                    for (k, v) in parsed.query_pairs() {
                        match k.as_ref() {
                            "url" => url_param = v.into_owned(),
                            "kind" => kind_param = v.into_owned(),
                            "mime" => mime_param = v.into_owned(),
                            "page" => page_param = v.into_owned(),
                            _ => {}
                        }
                    }
                    if !url_param.is_empty() {
                        let _ = ctx.app_handle().emit(
                            "maglev://browser-found",
                            serde_json::json!({
                                "url": url_param,
                                "kind": kind_param,
                                "mime": mime_param,
                                "pageUrl": page_param
                            }),
                        );
                    }
                }
            }
            http::Response::builder()
                .status(200)
                .header("Access-Control-Allow-Origin", "*")
                .body(Vec::new())
                .unwrap_or_else(|_| http::Response::new(Vec::new()))
        })
        .setup(|app| {
            let data_dir = app
                .path()
                .app_data_dir()
                .unwrap_or_else(|_| std::env::temp_dir().join("maglev-data"));
            let dl_dir = app
                .path()
                .download_dir()
                .unwrap_or_else(|_| data_dir.join("Downloads"))
                .join("Maglev");

            let state = Arc::new(AppState::new(data_dir, dl_dir));
            app.manage(state);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            // Core engine + storage + kv
            commands::engine::init_engine,
            commands::engine::shutdown_engine,
            commands::engine::engine_version,
            commands::engine::list_torrents,
            commands::engine::get_detail,
            commands::engine::get_piece_bitfield,
            commands::engine::stream_url,
            commands::engine::resolve_metadata,
            commands::engine::resolve_activity,
            commands::engine::cancel_resolve,
            commands::engine::add_torrent,
            commands::engine::pause_torrent,
            commands::engine::resume_torrent,
            commands::engine::resume_anyway_torrent,
            commands::engine::recheck_torrent,
            commands::engine::delete_torrent,
            commands::engine::pause_all,
            commands::engine::resume_all,
            commands::engine::set_included_files,
            commands::engine::set_file_priorities,
            commands::engine::remove_files,
            commands::engine::reannounce_torrent,
            commands::engine::add_trackers,
            commands::engine::remove_tracker,
            commands::engine::export_torrent,
            commands::engine::set_torrent_limits,
            commands::engine::move_storage,
            commands::engine::set_global_limits,
            commands::engine::apply_config,
            commands::engine::get_effective_config,
            commands::engine::set_transfers_allowed,
            commands::engine::set_network_metered,
            commands::engine::set_network_off,
            commands::engine::network_changed,
            commands::engine::scan_file_health_now,
            commands::engine::file_health,
            commands::engine::set_health,
            commands::engine::release_to_health,
            commands::engine::resolve_files,
            commands::engine::probe_url,
            commands::engine::probe_stream,
            commands::engine::add_download,
            commands::engine::finish_mux,
            commands::engine::set_mux_progress,
            commands::engine::allow_lan_host,
            commands::engine::pause_download,
            commands::engine::resume_download,
            commands::engine::resume_download_anyway,
            commands::engine::retry_download,
            commands::engine::remove_download,
            commands::engine::refresh_download_url,
            commands::engine::set_download_limits,
            commands::engine::sort_preview,
            commands::engine::check_free_space,
            commands::engine::get_storage_status,
            commands::engine::set_download_folder,
            commands::engine::set_governance,
            commands::engine::get_active_blocks,
            commands::engine::set_schedule,
            commands::engine::get_schedule_status,
            commands::engine::get_network_state,
            commands::engine::open_path,
            commands::engine::reveal_path,
            commands::engine::kv_get,
            commands::engine::kv_set,
            commands::engine::kv_remove,
            commands::engine::kv_export_all,
            commands::engine::kv_import_all,
            commands::engine::secret_get,
            commands::engine::secret_set,
            commands::engine::secret_remove,
            commands::engine::history_list,
            commands::engine::history_add,
            commands::engine::history_clear,
            // Debrid
            commands::debrid::debrid_set_token,
            commands::debrid::debrid_add,
            commands::debrid::debrid_job_action,
            commands::debrid::debrid_choose_files,
            commands::debrid::debrid_to_torrent,
            commands::debrid::debrid_refresh_link,
            commands::debrid::debrid_check,
            commands::debrid::debrid_signin_start,
            commands::debrid::debrid_signin_poll,
            commands::debrid::debrid_signin_cancel,
            commands::debrid::debrid_check_key,
            commands::debrid::debrid_account,
            commands::debrid::debrid_accounts,
            // Adblock filters
            commands::filters::filters_init_default,
            commands::filters::filters_compile,
            commands::filters::filters_load,
            commands::filters::filters_drop_pending,
            commands::filters::filters_check,
            commands::filters::filters_inspect,
            commands::filters::filters_cosmetic,
            commands::filters::filters_hidden_selectors,
            commands::filters::filters_load_resources,
            commands::filters::filters_redirect,
            commands::filters::filters_rewrite,
            commands::filters::filters_download_and_compile,
            // Network proxy, OpenRouter SSE, Subtitles, List sig verification
            commands::network::http_fetch,
            commands::network::openrouter_stream,
            commands::network::openrouter_cancel,
            commands::network::subtitle_hash,
            commands::network::save_subtitle,
            commands::network::unzip_subtitles,
            commands::network::verify_list_signature,
            // Video sites (yt-dlp + cookies)
            commands::video_sites::video_sites_resolve,
            commands::video_sites::video_sites_resolve_playlist,
            commands::video_sites::video_sites_cancel,
            commands::video_sites::video_sites_status,
            commands::video_sites::video_sites_update,
            commands::video_sites::video_sites_download,
            commands::video_sites::sign_in_import_cookies,
            commands::video_sites::sign_in_remove_cookies,
            commands::video_sites::sign_in_sites,
            // Browser child webviews
            commands::browser::browser_open_tab,
            commands::browser::browser_navigate,
            commands::browser::browser_set_bounds,
            commands::browser::browser_close_tab,
            commands::browser::browser_control,
            commands::browser::browser_set_prefs,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Maglev Tauri application");
}
