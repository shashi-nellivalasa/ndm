//! JNI exports for `com.maglev.engine.NativeCore`.
//!
//! Every export is a thin wrapper: read the arguments, run the engine call inside `catch_unwind`,
//! and return a JSON `Result` envelope string. Nothing here throws a Java exception.
//! The Kotlin externs are `@JvmStatic`, so each function receives a `JClass`.

use std::collections::HashMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, LazyLock};

use jni::objects::{JByteArray, JByteBuffer, JClass, JShortArray, JString};
use jni::sys::{jboolean, jint, jlong, jstring};
use jni::JNIEnv;
use parking_lot::Mutex;

use crate::engine::MaglevEngine;
use crate::error::{ok_empty, ok_envelope, panic_envelope, result_envelope, EngineError};
use crate::mp3::{Mp3Encoder, Mp3Error, Mp3Spec};
use crate::ogg_opus::{OpusError, OpusFile};
use crate::simd::MATRIX_SIZE;

static ENGINE: Mutex<Option<Arc<MaglevEngine>>> = Mutex::new(None);
static INIT_LOCK: Mutex<()> = Mutex::new(());

fn guarded(f: impl FnOnce() -> String) -> String {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| panic_envelope())
}

fn with_engine(f: impl FnOnce(&Arc<MaglevEngine>) -> String) -> String {
    // Clone the Arc out so the global lock is not held while the call blocks.
    let engine = ENGINE.lock().clone();
    match engine {
        Some(e) => f(&e),
        None => EngineError::not_initialized().to_json(),
    }
}

fn read_str(env: &mut JNIEnv, s: &JString) -> Option<String> {
    env.get_string(s).ok().map(String::from)
}

fn bad_argument() -> String {
    EngineError::internal("The app sent the engine something it couldn't read").to_json()
}

fn reply(env: &mut JNIEnv, out: &str) -> jstring {
    match env.new_string(out) {
        Ok(s) => s.into_raw(),
        Err(_) => std::ptr::null_mut(),
    }
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeInit(
    mut env: JNIEnv,
    _class: JClass,
    config_json: JString,
    session_dir: JString,
    default_download_dir: JString,
) -> jstring {
    // Core logs (info and above) go to logcat under the tag `MaglevCore`; once per process.
    crate::android_log::init();
    let args = (
        read_str(&mut env, &config_json),
        read_str(&mut env, &session_dir),
        read_str(&mut env, &default_download_dir),
    );
    let out = match args {
        (Some(cfg), Some(dir), Some(dl)) => guarded(|| {
            let _init = INIT_LOCK.lock();
            if let Some(existing) = ENGINE.lock().clone() {
                return ok_envelope(&existing.init_result());
            }
            match MaglevEngine::new(&cfg, &dir, &dl) {
                Ok(engine) => {
                    let r = ok_envelope(&engine.init_result());
                    *ENGINE.lock() = Some(engine);
                    r
                }
                Err(e) => e.to_json(),
            }
        }),
        _ => bad_argument(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeShutdown(
    mut env: JNIEnv,
    _class: JClass,
) -> jstring {
    let out = guarded(|| {
        let _init = INIT_LOCK.lock();
        let engine = ENGINE.lock().take();
        match engine {
            Some(e) => result_envelope(e.shutdown()),
            None => ok_empty(),
        }
    });
    reply(&mut env, &out)
}

/// Kotlin hands a saved debrid key to Rust at every start (and an empty string to forget it). The registry is
/// process-wide, so this works before the engine is started and survives an engine restart. The key is read, stored in
/// memory and never echoed back or logged.
#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeSetDebridToken(
    mut env: JNIEnv,
    _class: JClass,
    service: JString,
    token: JString,
) -> jstring {
    let out = guarded(|| {
        let (Some(service), Some(token)) = (read_str(&mut env, &service), read_str(&mut env, &token)) else {
            return bad_argument();
        };
        match crate::debrid::Service::parse(&service) {
            Some(svc) => {
                // With the engine running, the key and the service's jobs change in one locked call.
                match ENGINE.lock().clone() {
                    Some(e) => e.debrid_set_token(svc, &token),
                    None => {
                        crate::debrid::tokens::TOKENS.set(svc, &token);
                    }
                }
                ok_empty()
            }
            None => EngineError::new(crate::error::ErrorCode::InvalidArgument, "Unknown debrid service").to_json(),
        }
    });
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeResolveMetadata(
    mut env: JNIEnv,
    _class: JClass,
    source: JString,
    timeout_ms: jlong,
) -> jstring {
    let out = match read_str(&mut env, &source) {
        Some(s) => guarded(|| {
            with_engine(|e| result_envelope(e.resolve_metadata(&s, timeout_ms as i64)))
        }),
        None => bad_argument(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeResolveActivity(
    mut env: JNIEnv,
    _class: JClass,
    info_hash: JString,
) -> jstring {
    let out = match read_str(&mut env, &info_hash) {
        Some(h) => guarded(|| with_engine(|e| result_envelope(e.resolve_activity(&h)))),
        None => bad_argument(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeCancelResolve(
    mut env: JNIEnv,
    _class: JClass,
    info_hash: JString,
) -> jstring {
    let out = match read_str(&mut env, &info_hash) {
        Some(h) => guarded(|| {
            with_engine(|e| match e.cancel_resolve(&h) {
                Ok(()) => ok_empty(),
                Err(err) => err.to_json(),
            })
        }),
        None => bad_argument(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeAddTorrent(
    mut env: JNIEnv,
    _class: JClass,
    source: JString,
    options_json: JString,
) -> jstring {
    let out = match (read_str(&mut env, &source), read_str(&mut env, &options_json)) {
        (Some(s), Some(o)) => guarded(|| with_engine(|e| result_envelope(e.add_torrent(&s, &o)))),
        _ => bad_argument(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeListTorrents(
    mut env: JNIEnv,
    _class: JClass,
) -> jstring {
    let out = guarded(|| with_engine(|e| result_envelope(e.list())));
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeGetDetail(
    mut env: JNIEnv,
    _class: JClass,
    id: JString,
) -> jstring {
    let out = match read_str(&mut env, &id) {
        Some(id) => guarded(|| with_engine(|e| result_envelope(e.detail(&id)))),
        None => bad_argument(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativePause(
    mut env: JNIEnv,
    _class: JClass,
    id: JString,
) -> jstring {
    let out = match read_str(&mut env, &id) {
        Some(id) => guarded(|| with_engine(|e| result_envelope(e.pause(&id)))),
        None => bad_argument(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeResume(
    mut env: JNIEnv,
    _class: JClass,
    id: JString,
) -> jstring {
    let out = match read_str(&mut env, &id) {
        Some(id) => guarded(|| with_engine(|e| result_envelope(e.resume(&id)))),
        None => bad_argument(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeResumeAnyway(
    mut env: JNIEnv,
    _class: JClass,
    id: JString,
) -> jstring {
    let out = match read_str(&mut env, &id) {
        Some(id) => guarded(|| with_engine(|e| result_envelope(e.resume_anyway(&id)))),
        None => bad_argument(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeRecheck(
    mut env: JNIEnv,
    _class: JClass,
    id: JString,
) -> jstring {
    let out = match read_str(&mut env, &id) {
        Some(id) => guarded(|| with_engine(|e| result_envelope(e.recheck(&id)))),
        None => bad_argument(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeDelete(
    mut env: JNIEnv,
    _class: JClass,
    id: JString,
    delete_files: jboolean,
) -> jstring {
    let out = match read_str(&mut env, &id) {
        Some(id) => guarded(|| {
            with_engine(|e| result_envelope(e.delete(&id, delete_files != 0)))
        }),
        None => bad_argument(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeSetIncludedFiles(
    mut env: JNIEnv,
    _class: JClass,
    id: JString,
    indices_json: JString,
) -> jstring {
    let out = match (read_str(&mut env, &id), read_str(&mut env, &indices_json)) {
        (Some(id), Some(ix)) => guarded(|| {
            with_engine(|e| result_envelope(e.set_included_files(&id, &ix)))
        }),
        _ => bad_argument(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeSetFilePriorities(
    mut env: JNIEnv,
    _class: JClass,
    id: JString,
    priorities_json: JString,
) -> jstring {
    let out = match (read_str(&mut env, &id), read_str(&mut env, &priorities_json)) {
        (Some(id), Some(json)) => guarded(|| {
            with_engine(|e| result_envelope(e.set_file_priorities(&id, &json)))
        }),
        _ => bad_argument(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeRemoveFiles(
    mut env: JNIEnv,
    _class: JClass,
    id: JString,
    indices_json: JString,
) -> jstring {
    let out = match (read_str(&mut env, &id), read_str(&mut env, &indices_json)) {
        (Some(id), Some(ix)) => guarded(|| {
            with_engine(|e| result_envelope(e.remove_files(&id, &ix)))
        }),
        _ => bad_argument(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeSetTorrentLimits(
    mut env: JNIEnv,
    _class: JClass,
    id: JString,
    limits_json: JString,
) -> jstring {
    let out = match (read_str(&mut env, &id), read_str(&mut env, &limits_json)) {
        (Some(id), Some(json)) => guarded(|| {
            with_engine(|e| result_envelope(e.set_torrent_limits(&id, &json)))
        }),
        _ => bad_argument(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeMoveStorage(
    mut env: JNIEnv,
    _class: JClass,
    id: JString,
    dest_dir: JString,
) -> jstring {
    let out = match (read_str(&mut env, &id), read_str(&mut env, &dest_dir)) {
        (Some(id), Some(dest)) => guarded(|| {
            with_engine(|e| result_envelope(e.move_storage(&id, &dest)))
        }),
        _ => bad_argument(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeReannounce(
    mut env: JNIEnv,
    _class: JClass,
    id: JString,
) -> jstring {
    let out = match read_str(&mut env, &id) {
        Some(id) => guarded(|| with_engine(|e| result_envelope(e.reannounce(&id)))),
        None => bad_argument(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeAddTrackers(
    mut env: JNIEnv,
    _class: JClass,
    id: JString,
    urls_json: JString,
) -> jstring {
    let out = match (read_str(&mut env, &id), read_str(&mut env, &urls_json)) {
        (Some(id), Some(urls)) => guarded(|| {
            with_engine(|e| result_envelope(e.add_trackers(&id, &urls)))
        }),
        _ => bad_argument(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeRemoveTracker(
    mut env: JNIEnv,
    _class: JClass,
    id: JString,
    url: JString,
) -> jstring {
    let out = match (read_str(&mut env, &id), read_str(&mut env, &url)) {
        (Some(id), Some(url)) => guarded(|| {
            with_engine(|e| result_envelope(e.remove_tracker(&id, &url)))
        }),
        _ => bad_argument(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeExportTorrent(
    mut env: JNIEnv,
    _class: JClass,
    id: JString,
    dest_path: JString,
) -> jstring {
    let out = match (read_str(&mut env, &id), read_str(&mut env, &dest_path)) {
        (Some(id), Some(dest)) => guarded(|| {
            with_engine(|e| result_envelope(e.export_torrent(&id, &dest)))
        }),
        _ => bad_argument(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeSetHealth(
    mut env: JNIEnv,
    _class: JClass,
    id: JString,
    tag: JString,
) -> jstring {
    let out = match (read_str(&mut env, &id), read_str(&mut env, &tag)) {
        (Some(id), Some(tag)) => guarded(|| with_engine(|e| result_envelope(e.set_health(&id, &tag)))),
        _ => bad_argument(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeReleaseToHealth(
    mut env: JNIEnv,
    _class: JClass,
    id: JString,
) -> jstring {
    let out = match read_str(&mut env, &id) {
        Some(id) => guarded(|| with_engine(|e| result_envelope(e.release_to_health(&id)))),
        None => bad_argument(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeScanFileHealth(
    mut env: JNIEnv,
    _class: JClass,
) -> jstring {
    let out = guarded(|| with_engine(|e| result_envelope(e.scan_file_health_now())));
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeFileHealth(
    mut env: JNIEnv,
    _class: JClass,
    id: JString,
) -> jstring {
    let out = match read_str(&mut env, &id) {
        Some(id) => guarded(|| with_engine(|e| result_envelope(e.file_health(&id)))),
        None => bad_argument(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeResolveFiles(
    mut env: JNIEnv,
    _class: JClass,
    id: JString,
    action: JString,
    indices_json: JString,
    dir: JString,
) -> jstring {
    let args = (
        read_str(&mut env, &id),
        read_str(&mut env, &action),
        read_str(&mut env, &indices_json),
        read_str(&mut env, &dir),
    );
    let out = match args {
        (Some(id), Some(action), Some(ix), Some(dir)) => guarded(|| {
            with_engine(|e| result_envelope(e.resolve_files(&id, &action, &ix, &dir)))
        }),
        _ => bad_argument(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeSetGlobalLimits(
    mut env: JNIEnv,
    _class: JClass,
    down_bps: jlong,
    up_bps: jlong,
) -> jstring {
    let out = guarded(|| {
        with_engine(|e| result_envelope(e.set_global_limits(down_bps as i64, up_bps as i64)))
    });
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeApplyConfig(
    mut env: JNIEnv,
    _class: JClass,
    config_json: JString,
) -> jstring {
    let out = match read_str(&mut env, &config_json) {
        Some(c) => guarded(|| with_engine(|e| result_envelope(e.apply_config(&c)))),
        None => bad_argument(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeGetEffectiveConfig(
    mut env: JNIEnv,
    _class: JClass,
) -> jstring {
    let out = guarded(|| with_engine(|e| ok_envelope(&e.effective_config())));
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeSetTransfersAllowed(
    mut env: JNIEnv,
    _class: JClass,
    allowed: jboolean,
    reason: JString,
) -> jstring {
    let out = match read_str(&mut env, &reason) {
        Some(r) => guarded(|| {
            with_engine(|e| result_envelope(e.set_transfers_allowed(allowed != 0, &r)))
        }),
        None => bad_argument(),
    };
    reply(&mut env, &out)
}

/// Whether the active network is metered. Splits the bytes an item moved; never pauses anything.
#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeSetNetworkMetered(
    mut env: JNIEnv,
    _class: JClass,
    metered: jboolean,
) -> jstring {
    let out = guarded(|| {
        with_engine(|e| {
            e.set_network_metered(metered != 0);
            result_envelope(Ok(()))
        })
    });
    reply(&mut env, &out)
}

/// The next `nativeInit` builds the session without DHT, the listening socket, local
/// discovery and trackers (the VPN rule blocks transfers). Needs no engine: Kotlin sets it before it starts one.
#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeSetNetworkOff(
    mut env: JNIEnv,
    _class: JClass,
    off: jboolean,
) -> jstring {
    let out = guarded(|| {
        crate::engine::set_network_off(off != 0);
        ok_empty()
    });
    reply(&mut env, &out)
}

/// The default network changed to another live network. Link downloads reconnect.
#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeNetworkChanged(mut env: JNIEnv, _class: JClass) -> jstring {
    let out = guarded(|| {
        with_engine(|e| {
            e.network_changed();
            result_envelope(Ok(()))
        })
    });
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeGetPieceBitfield(
    mut env: JNIEnv,
    _class: JClass,
    id: JString,
    out: JByteBuffer,
) -> jint {
    let id = match read_str(&mut env, &id) {
        Some(id) => id,
        None => return 0,
    };
    let addr = match env.get_direct_buffer_address(&out) {
        Ok(a) if !a.is_null() => a,
        _ => return 0,
    };
    match env.get_direct_buffer_capacity(&out) {
        Ok(cap) if cap >= MATRIX_SIZE => {}
        _ => return 0,
    }
    let written = catch_unwind(AssertUnwindSafe(|| {
        let engine = ENGINE.lock().clone();
        let engine = match engine {
            Some(e) => e,
            None => return 0,
        };
        let mut grid = [0u8; MATRIX_SIZE];
        if !engine.piece_bitfield(&id, &mut grid) {
            return 0;
        }
        // SAFETY: `addr` points at a direct ByteBuffer whose capacity was checked to be at least
        // MATRIX_SIZE bytes, and the buffer stays alive for the duration of this call.
        unsafe { std::ptr::copy_nonoverlapping(grid.as_ptr(), addr, MATRIX_SIZE) };
        MATRIX_SIZE as jint
    }));
    written.unwrap_or(0)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeStreamUrl(
    mut env: JNIEnv,
    _class: JClass,
    id: JString,
    file_index: jint,
) -> jstring {
    let out = match read_str(&mut env, &id) {
        Some(id) => guarded(|| with_engine(|e| result_envelope(e.stream_url(&id, file_index)))),
        None => bad_argument(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeVersion(
    mut env: JNIEnv,
    _class: JClass,
) -> jstring {
    let out = guarded(MaglevEngine::version);
    reply(&mut env, &out)
}

// ---- URL downloads ----------------------------------------------------

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeProbeUrl(
    mut env: JNIEnv,
    _class: JClass,
    url: JString,
    options_json: JString,
    timeout_ms: jlong,
) -> jstring {
    let out = match (read_str(&mut env, &url), read_str(&mut env, &options_json)) {
        (Some(u), Some(o)) => guarded(|| {
            with_engine(|e| result_envelope(e.probe_url(&u, &o, timeout_ms as i64)))
        }),
        _ => bad_argument(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeProbeStream(
    mut env: JNIEnv,
    _class: JClass,
    url: JString,
    options_json: JString,
    timeout_ms: jlong,
) -> jstring {
    let out = match (read_str(&mut env, &url), read_str(&mut env, &options_json)) {
        (Some(u), Some(o)) => guarded(|| {
            with_engine(|e| result_envelope(e.probe_stream(&u, &o, timeout_ms as i64)))
        }),
        _ => bad_argument(),
    };
    reply(&mut env, &out)
}

/// `error_message` is an empty string when there is none.
#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeFinishMux(
    mut env: JNIEnv,
    _class: JClass,
    id: JString,
    ok: jboolean,
    error_message: JString,
) -> jstring {
    let out = match (read_str(&mut env, &id), read_str(&mut env, &error_message)) {
        (Some(id), Some(m)) => guarded(|| {
            with_engine(|e| result_envelope(e.finish_mux(&id, ok != 0, &m)))
        }),
        _ => bad_argument(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeAddDownload(
    mut env: JNIEnv,
    _class: JClass,
    url: JString,
    options_json: JString,
) -> jstring {
    let out = match (read_str(&mut env, &url), read_str(&mut env, &options_json)) {
        (Some(u), Some(o)) => guarded(|| with_engine(|e| result_envelope(e.add_download(&u, &o)))),
        _ => bad_argument(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativePauseDownload(
    mut env: JNIEnv,
    _class: JClass,
    id: JString,
) -> jstring {
    let out = match read_str(&mut env, &id) {
        Some(id) => guarded(|| with_engine(|e| result_envelope(e.pause_download(&id)))),
        None => bad_argument(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeResumeDownload(
    mut env: JNIEnv,
    _class: JClass,
    id: JString,
) -> jstring {
    let out = match read_str(&mut env, &id) {
        Some(id) => guarded(|| with_engine(|e| result_envelope(e.resume_download(&id)))),
        None => bad_argument(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeResumeDownloadAnyway(
    mut env: JNIEnv,
    _class: JClass,
    id: JString,
) -> jstring {
    let out = match read_str(&mut env, &id) {
        Some(id) => guarded(|| with_engine(|e| result_envelope(e.resume_download_anyway(&id)))),
        None => bad_argument(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeRetryDownload(
    mut env: JNIEnv,
    _class: JClass,
    id: JString,
) -> jstring {
    let out = match read_str(&mut env, &id) {
        Some(id) => guarded(|| with_engine(|e| result_envelope(e.retry_download(&id)))),
        None => bad_argument(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeRemoveDownload(
    mut env: JNIEnv,
    _class: JClass,
    id: JString,
    delete_files: jboolean,
) -> jstring {
    let out = match read_str(&mut env, &id) {
        Some(id) => guarded(|| {
            with_engine(|e| result_envelope(e.remove_download(&id, delete_files != 0)))
        }),
        None => bad_argument(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeRefreshDownloadUrl(
    mut env: JNIEnv,
    _class: JClass,
    id: JString,
    url: JString,
    options_json: JString,
) -> jstring {
    let out = match (
        read_str(&mut env, &id),
        read_str(&mut env, &url),
        read_str(&mut env, &options_json),
    ) {
        (Some(id), Some(u), Some(o)) => guarded(|| {
            with_engine(|e| result_envelope(e.refresh_download_url(&id, &u, &o)))
        }),
        _ => bad_argument(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeAllowLanHost(
    mut env: JNIEnv,
    _class: JClass,
    id: JString,
) -> jstring {
    let out = match read_str(&mut env, &id) {
        Some(id) => guarded(|| with_engine(|e| result_envelope(e.allow_lan_host(&id)))),
        _ => bad_argument(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeSetDownloadLimits(
    mut env: JNIEnv,
    _class: JClass,
    id: JString,
    json: JString,
) -> jstring {
    let out = match (read_str(&mut env, &id), read_str(&mut env, &json)) {
        (Some(id), Some(j)) => guarded(|| {
            with_engine(|e| result_envelope(e.set_download_limits(&id, &j)))
        }),
        _ => bad_argument(),
    };
    reply(&mut env, &out)
}

// ---- debrid ----------------------------------------------------------------------------------------------

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeAddDebridTorrent(
    mut env: JNIEnv,
    _class: JClass,
    a: JString,
    b: JString,
) -> jstring {
    let out = match (read_str(&mut env, &a), read_str(&mut env, &b)) {
        (Some(a), Some(b)) => guarded(|| with_engine(|e| result_envelope(e.debrid_add(&a, &b)))),
        _ => bad_argument(),
    };
    reply(&mut env, &out)
}

/// Kotlin's progress of a sound conversion, in thousandths (negative = unknown). Returns the usual envelope; Kotlin
/// ignores it, because a download that is gone or no longer waiting is nothing to act on.
#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeMuxProgress(
    mut env: JNIEnv,
    _class: JClass,
    id: JString,
    permille: jint,
) -> jstring {
    let out = match read_str(&mut env, &id) {
        Some(id) => guarded(|| with_engine(|e| result_envelope(e.set_mux_progress(&id, permille)))),
        None => bad_argument(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeDebridJobAction(
    mut env: JNIEnv,
    _class: JClass,
    a: JString,
    b: JString,
) -> jstring {
    let out = match (read_str(&mut env, &a), read_str(&mut env, &b)) {
        (Some(a), Some(b)) => guarded(|| with_engine(|e| result_envelope(e.debrid_job_action(&a, &b)))),
        _ => bad_argument(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeDebridChooseFiles(
    mut env: JNIEnv,
    _class: JClass,
    a: JString,
    b: JString,
) -> jstring {
    let out = match (read_str(&mut env, &a), read_str(&mut env, &b)) {
        (Some(a), Some(b)) => guarded(|| with_engine(|e| result_envelope(e.debrid_choose_files(&a, &b)))),
        _ => bad_argument(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeDebridToTorrent(
    mut env: JNIEnv,
    _class: JClass,
    a: JString,
) -> jstring {
    let out = match read_str(&mut env, &a) {
        Some(a) => guarded(|| with_engine(|e| result_envelope(e.debrid_to_torrent(&a)))),
        _ => bad_argument(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeDebridRefreshLink(
    mut env: JNIEnv,
    _class: JClass,
    a: JString,
) -> jstring {
    let out = match read_str(&mut env, &a) {
        Some(a) => guarded(|| with_engine(|e| result_envelope(e.debrid_refresh_link(&a)))),
        _ => bad_argument(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeDebridCheck(
    mut env: JNIEnv,
    _class: JClass,
    a: JString,
    b: JString,
) -> jstring {
    let out = match (read_str(&mut env, &a), read_str(&mut env, &b)) {
        (Some(a), Some(b)) => guarded(|| with_engine(|e| result_envelope(e.debrid_check(&a, &b)))),
        _ => bad_argument(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeDebridSignInStart(
    mut env: JNIEnv,
    _class: JClass,
    a: JString,
) -> jstring {
    let out = match read_str(&mut env, &a) {
        Some(a) => guarded(|| with_engine(|e| result_envelope(e.debrid_signin_start(&a)))),
        _ => bad_argument(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeDebridSignInPoll(
    mut env: JNIEnv,
    _class: JClass,
    a: JString,
) -> jstring {
    let out = match read_str(&mut env, &a) {
        Some(a) => guarded(|| with_engine(|e| result_envelope(e.debrid_signin_poll(&a)))),
        _ => bad_argument(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeDebridSignInCancel(
    mut env: JNIEnv,
    _class: JClass,
    a: JString,
) -> jstring {
    let out = match read_str(&mut env, &a) {
        Some(a) => guarded(|| with_engine(|e| result_envelope(e.debrid_signin_cancel(&a)))),
        _ => bad_argument(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeDebridCheckKey(
    mut env: JNIEnv,
    _class: JClass,
    a: JString,
    b: JString,
) -> jstring {
    let out = match (read_str(&mut env, &a), read_str(&mut env, &b)) {
        (Some(a), Some(b)) => guarded(|| with_engine(|e| result_envelope(e.debrid_check_key(&a, &b)))),
        _ => bad_argument(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeDebridAccount(
    mut env: JNIEnv,
    _class: JClass,
    a: JString,
) -> jstring {
    let out = match read_str(&mut env, &a) {
        Some(a) => guarded(|| with_engine(|e| result_envelope(e.debrid_account(&a)))),
        _ => bad_argument(),
    };
    reply(&mut env, &out)
}

// ---- MP3 encoder handles ---------------------------------------------------------------------------------------
//
// Not JSON: a conversion sends many small chunks of sound, so these calls take and return plain values like
// `nativeGetPieceBitfield`. A handle is a number, not a pointer, so a stale one is refused instead of crashing.

type EncoderSlot = Arc<Mutex<Mp3Encoder>>;

static ENCODERS: LazyLock<Mutex<HashMap<i64, EncoderSlot>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
static NEXT_ENCODER: AtomicI64 = AtomicI64::new(1);

fn encoder(handle: i64) -> Option<EncoderSlot> {
    ENCODERS.lock().get(&handle).cloned()
}

/// The reply of `nativeMp3Encode` and `nativeMp3Finish`: 0 done, 1 the storage is full, 2 anything else.
const MP3_OK: jint = 0;
const MP3_NO_SPACE: jint = 1;
const MP3_FAILED: jint = 2;

fn mp3_reply(r: Result<(), Mp3Error>) -> jint {
    match r {
        Ok(()) => MP3_OK,
        Err(Mp3Error::NoSpace) => MP3_NO_SPACE,
        Err(_) => MP3_FAILED,
    }
}

/// Opens `path` (which must not exist) for an MP3 and returns a handle: 0 when that failed (bad settings or an
/// unwritable folder), -1 when the storage is full. `title`, `artist` and `cover` may be empty.
#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeMp3Open(
    mut env: JNIEnv,
    _class: JClass,
    path: JString,
    sample_rate: jint,
    channels: jint,
    kbps: jint,
    title: JString,
    artist: JString,
    cover: JByteArray,
) -> jlong {
    let (Some(path), Some(title), Some(artist)) =
        (read_str(&mut env, &path), read_str(&mut env, &title), read_str(&mut env, &artist))
    else {
        return 0;
    };
    let cover = env.convert_byte_array(&cover).unwrap_or_default();
    if sample_rate <= 0 || channels <= 0 || kbps < 0 {
        return 0;
    }
    let spec = Mp3Spec { sample_rate: sample_rate as u32, channels: channels as u32, kbps: kbps as u32, title, artist, cover };
    catch_unwind(AssertUnwindSafe(|| match Mp3Encoder::create(std::path::Path::new(&path), &spec) {
        Ok(enc) => {
            let handle = NEXT_ENCODER.fetch_add(1, Ordering::Relaxed);
            ENCODERS.lock().insert(handle, Arc::new(Mutex::new(enc)));
            handle
        }
        Err(Mp3Error::NoSpace) => -1,
        Err(_) => 0,
    }))
    .unwrap_or(0)
}

/// Encodes the first `count` samples of `pcm` (16-bit, interleaved for stereo) and writes the result to the file.
/// Not 0 means the encoder failed (1 the storage is full) or the handle is unknown; the caller then aborts.
#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeMp3Encode(
    env: JNIEnv,
    _class: JClass,
    handle: jlong,
    pcm: JShortArray,
    count: jint,
) -> jint {
    let Some(slot) = encoder(handle) else { return MP3_FAILED };
    let have = env.get_array_length(&pcm).unwrap_or(0);
    if count < 0 || count > have {
        return MP3_FAILED;
    }
    let mut samples = vec![0i16; count as usize];
    if env.get_short_array_region(&pcm, 0, &mut samples).is_err() {
        return MP3_FAILED;
    }
    catch_unwind(AssertUnwindSafe(|| mp3_reply(slot.lock().encode(&mut samples)))).unwrap_or(MP3_FAILED)
}

/// Writes the last frames and the header and closes the file. The handle is gone afterwards, whatever the result.
/// Replies like `nativeMp3Encode`.
#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeMp3Finish(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
) -> jint {
    let Some(slot) = ENCODERS.lock().remove(&handle) else { return MP3_FAILED };
    catch_unwind(AssertUnwindSafe(|| match Arc::try_unwrap(slot) {
        Ok(m) => mp3_reply(m.into_inner().finish()),
        // Another call still holds it (a bug in the caller): refuse rather than wait.
        Err(_) => MP3_FAILED,
    }))
    .unwrap_or(MP3_FAILED)
}

/// Drops the encoder without finishing it. Kotlin deletes the half-written file. Safe to call twice.
#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeMp3Abort(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
) {
    let slot = ENCODERS.lock().remove(&handle);
    let _ = catch_unwind(AssertUnwindSafe(move || drop(slot)));
}

// ---- Opus writer handles ---------------------------------------------------------------------------------------
//
// Same shape as the MP3 handles above: a number, not a pointer, and the lock is per writer.

type OpusSlot = Arc<Mutex<OpusFile>>;

static OPUS_WRITERS: LazyLock<Mutex<HashMap<i64, OpusSlot>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
static NEXT_OPUS_WRITER: AtomicI64 = AtomicI64::new(1);

fn opus_reply(r: Result<(), OpusError>) -> jint {
    match r {
        Ok(()) => MP3_OK,
        Err(OpusError::NoSpace) => MP3_NO_SPACE,
        Err(_) => MP3_FAILED,
    }
}

/// Opens `path` (which must not exist) for an Ogg Opus file and writes its header pages. `head` is the OpusHead packet.
/// Returns a handle: 0 when that failed (a bad head or an unwritable folder), -1 when the storage is full. `title`,
/// `artist` and `cover` may be empty.
#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeOpusOpen(
    mut env: JNIEnv,
    _class: JClass,
    path: JString,
    head: JByteArray,
    title: JString,
    artist: JString,
    cover: JByteArray,
    cover_mime: JString,
) -> jlong {
    let (Some(path), Some(title), Some(artist), Some(mime)) = (
        read_str(&mut env, &path),
        read_str(&mut env, &title),
        read_str(&mut env, &artist),
        read_str(&mut env, &cover_mime),
    ) else {
        return 0;
    };
    let head = env.convert_byte_array(&head).unwrap_or_default();
    let cover = env.convert_byte_array(&cover).unwrap_or_default();
    catch_unwind(AssertUnwindSafe(|| match OpusFile::create(std::path::Path::new(&path), &head, &title, &artist, &cover, &mime) {
        Ok(f) => {
            let handle = NEXT_OPUS_WRITER.fetch_add(1, Ordering::Relaxed);
            OPUS_WRITERS.lock().insert(handle, Arc::new(Mutex::new(f)));
            handle
        }
        Err(OpusError::NoSpace) => -1,
        Err(_) => 0,
    }))
    .unwrap_or(0)
}

/// Writes one Opus packet. 0 done, 1 the storage is full, 2 anything else (a bad packet or an unknown handle); the
/// caller then aborts.
#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeOpusWrite(
    env: JNIEnv,
    _class: JClass,
    handle: jlong,
    packet: JByteArray,
) -> jint {
    let Some(slot) = OPUS_WRITERS.lock().get(&handle).cloned() else { return MP3_FAILED };
    let Ok(bytes) = env.convert_byte_array(&packet) else { return MP3_FAILED };
    catch_unwind(AssertUnwindSafe(|| opus_reply(slot.lock().write(&bytes)))).unwrap_or(MP3_FAILED)
}

/// Writes the last page (end of stream) and closes the file. The handle is gone afterwards, whatever the result.
/// Replies like `nativeOpusWrite`.
#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeOpusFinish(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
) -> jint {
    let Some(slot) = OPUS_WRITERS.lock().remove(&handle) else { return MP3_FAILED };
    catch_unwind(AssertUnwindSafe(|| match Arc::try_unwrap(slot) {
        Ok(m) => opus_reply(m.into_inner().finish()),
        // Another call still holds it (a bug in the caller): refuse rather than wait.
        Err(_) => MP3_FAILED,
    }))
    .unwrap_or(MP3_FAILED)
}

/// Drops the writer without finishing it. Kotlin deletes the half-written file. Safe to call twice.
#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeOpusAbort(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
) {
    let slot = OPUS_WRITERS.lock().remove(&handle);
    let _ = catch_unwind(AssertUnwindSafe(move || drop(slot)));
}

/// Computes the type folder preview from a file name, content type, or chosen torrent file list.
/// Returns plain JSON `{"folder": ... | null, "known": bool}`.
#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeSortPreview(
    mut env: JNIEnv,
    _class: JClass,
    request_json: JString,
) -> jstring {
    let out = match read_str(&mut env, &request_json) {
        Some(json) => guarded(|| {
            let folders = ENGINE.lock().clone().map(|e| e.sort_folders()).unwrap_or_default();
            crate::sort::sort_preview_json_with_folders(&json, &folders)
        }),
        None => r#"{"folder":null,"known":false}"#.to_string(),
    };
    reply(&mut env, &out)
}
