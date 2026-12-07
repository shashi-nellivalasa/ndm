//! JNI exports of the filter engine for `com.maglev.engine.NativeCore`.
//!
//! Same rules as `crate::jni`: read the arguments, run inside `catch_unwind`, answer a JSON envelope, never
//! throw into Java. `nativeFiltersCheck` is the exception to JSON: it runs for every request a page makes,
//! so it answers an `Int` (see `handbook/engine-boundary.md`).

use std::panic::{catch_unwind, AssertUnwindSafe};

use jni::objects::{JClass, JString};
use jni::sys::{jint, jlong, jstring};
use jni::JNIEnv;

use crate::error::{ok_envelope, panic_envelope, EngineError};

use super::{FilterError, ListSpec};

fn guarded(f: impl FnOnce() -> String) -> String {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| panic_envelope())
}

fn read_str(env: &mut JNIEnv, s: &JString) -> Option<String> {
    env.get_string(s).ok().map(String::from)
}

fn reply(env: &mut JNIEnv, out: &str) -> jstring {
    match env.new_string(out) {
        Ok(s) => s.into_raw(),
        Err(_) => std::ptr::null_mut(),
    }
}

fn bad_argument() -> String {
    EngineError::internal("The app sent the filter engine something it couldn't read").to_json()
}

fn envelope<T: serde::Serialize>(r: Result<T, FilterError>) -> String {
    match r {
        Ok(v) => ok_envelope(&v),
        Err(e) => e.to_json(),
    }
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeFiltersCompile(
    mut env: JNIEnv,
    _class: JClass,
    epoch: jlong,
    lists_json: JString,
    out_path: JString,
) -> jstring {
    let out = match (
        read_str(&mut env, &lists_json),
        read_str(&mut env, &out_path),
    ) {
        (Some(lists), Some(path)) => {
            guarded(|| match serde_json::from_str::<Vec<ListSpec>>(&lists) {
                Ok(specs) => envelope(super::compile_to_file(epoch, &specs, &path)),
                Err(_) => bad_argument(),
            })
        }
        _ => bad_argument(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeFiltersLoad(
    mut env: JNIEnv,
    _class: JClass,
    path: JString,
    epoch: jlong,
) -> jstring {
    let out = match read_str(&mut env, &path) {
        Some(p) => guarded(|| {
            envelope(super::load(&p, epoch).map(|bytes| serde_json::json!({ "bytes": bytes })))
        }),
        None => bad_argument(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeFiltersCheck(
    mut env: JNIEnv,
    _class: JClass,
    url: JString,
    source_url: JString,
    kind: JString,
    method: JString,
) -> jint {
    let args = (
        read_str(&mut env, &url),
        read_str(&mut env, &source_url),
        read_str(&mut env, &kind),
        read_str(&mut env, &method),
    );
    match args {
        (Some(u), Some(s), Some(k), Some(m)) => {
            catch_unwind(AssertUnwindSafe(|| super::check(&u, &s, &k, &m)))
                .unwrap_or(super::UNREADABLE)
        }
        _ => super::UNREADABLE,
    }
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeFiltersInspect(
    mut env: JNIEnv,
    _class: JClass,
    path: JString,
    format: JString,
    old_path: JString,
) -> jstring {
    let args = (
        read_str(&mut env, &path),
        read_str(&mut env, &format),
        read_str(&mut env, &old_path),
    );
    let out = match args {
        (Some(p), Some(f), Some(o)) => guarded(|| envelope(super::inspect(&p, &f, &o))),
        _ => bad_argument(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeFiltersDrop(
    mut env: JNIEnv,
    _class: JClass,
    epoch: jlong,
) -> jstring {
    let out = guarded(|| {
        super::drop_pending(epoch);
        crate::error::ok_empty()
    });
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeFiltersCosmetic(
    mut env: JNIEnv,
    _class: JClass,
    url: JString,
) -> jstring {
    let out = match read_str(&mut env, &url) {
        Some(u) => guarded(|| ok_envelope(&super::cosmetic(&u))),
        None => bad_argument(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeFiltersHiddenIds(
    mut env: JNIEnv,
    _class: JClass,
    classes_json: JString,
    ids_json: JString,
    exceptions_json: JString,
) -> jstring {
    let args = (
        read_str(&mut env, &classes_json),
        read_str(&mut env, &ids_json),
        read_str(&mut env, &exceptions_json),
    );
    let out = match args {
        (Some(c), Some(i), Some(x)) => guarded(|| {
            let parse = |s: &str| serde_json::from_str::<Vec<String>>(s);
            match (parse(&c), parse(&i), parse(&x)) {
                (Ok(c), Ok(i), Ok(x)) => ok_envelope(&serde_json::json!({
                    "selectors": super::hidden_selectors(&c, &i, &x)
                })),
                _ => bad_argument(),
            }
        }),
        _ => bad_argument(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeFiltersResources(
    mut env: JNIEnv,
    _class: JClass,
    path: JString,
) -> jstring {
    let out = match read_str(&mut env, &path) {
        Some(p) => guarded(|| {
            envelope(super::load_resources(&p).map(|n| serde_json::json!({ "count": n })))
        }),
        None => bad_argument(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeFiltersRedirect(
    mut env: JNIEnv,
    _class: JClass,
    url: JString,
    source_url: JString,
    kind: JString,
    method: JString,
) -> jstring {
    let args = (
        read_str(&mut env, &url),
        read_str(&mut env, &source_url),
        read_str(&mut env, &kind),
        read_str(&mut env, &method),
    );
    let out = match args {
        (Some(u), Some(s), Some(k), Some(m)) => guarded(|| {
            ok_envelope(&serde_json::json!({ "redirect": super::redirect(&u, &s, &k, &m) }))
        }),
        _ => bad_argument(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_maglev_engine_NativeCore_nativeFiltersRewrite(
    mut env: JNIEnv,
    _class: JClass,
    url: JString,
    source_url: JString,
) -> jstring {
    let args = (read_str(&mut env, &url), read_str(&mut env, &source_url));
    let out = match args {
        (Some(u), Some(s)) => guarded(|| {
            ok_envelope(&serde_json::json!({ "url": super::rewrite(&u, &s) }))
        }),
        _ => bad_argument(),
    };
    reply(&mut env, &out)
}
