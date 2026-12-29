//! JNI boundary. Kotlin passes a config JSON string in and reads status
//! JSON back; Phase 2 adds transfer queries and the SAF callback bridge.
//!
//! SAF callbacks: `com.nodeva.app.SafBridge` static methods are invoked
//! from Rust worker threads (Tokio), so at `nativeStart` — which runs on
//! a Java thread with the app classloader — we resolve the SafBridge
//! class and keep a `GlobalRef` to it plus the `JavaVM`. Later calls
//! attach the current thread, invoke the static method through that
//! global class reference (correct classloader), clear any Java
//! exception, and detach. Resolving the class lazily from a native
//! thread would use the system classloader and fail to find app classes.

use jni::objects::{GlobalRef, JClass, JObject, JString, JValue};
use jni::sys::{jint, jstring, JNI_VERSION_1_6};
use jni::{JNIEnv, JavaVM};
use std::ffi::c_void;
use std::sync::OnceLock;

static JAVA_VM: OnceLock<JavaVM> = OnceLock::new();
static SAF_BRIDGE_CLASS: OnceLock<GlobalRef> = OnceLock::new();

fn to_jstring(env: &mut JNIEnv, s: &str) -> jstring {
    env.new_string(s).map(|v| v.into_raw()).unwrap_or(std::ptr::null_mut())
}

fn from_jstring(env: &mut JNIEnv, s: &JString) -> String {
    env.get_string(s).map(|v| v.into()).unwrap_or_default()
}

/// Called by the VM when the library is loaded. Only the JavaVM is kept
/// here; app classes cannot be resolved from this thread's classloader.
#[no_mangle]
pub extern "system" fn JNI_OnLoad(vm: JavaVM, _reserved: *mut c_void) -> jint {
    let _ = JAVA_VM.set(vm);
    JNI_VERSION_1_6
}

/// Resolve and pin `com.nodeva.app.SafBridge`. Failure is not fatal:
/// SAF roots then report `root_unavailable` and path roots keep working.
fn register_saf_bridge(env: &mut JNIEnv) {
    if SAF_BRIDGE_CLASS.get().is_some() {
        return;
    }
    if let Ok(vm) = env.get_java_vm() {
        let _ = JAVA_VM.set(vm);
    }
    match env.find_class("com/nodeva/app/SafBridge") {
        Ok(class) => match env.new_global_ref(class) {
            Ok(global) => {
                let _ = SAF_BRIDGE_CLASS.set(global);
            }
            Err(_) => clear_exception(env),
        },
        Err(_) => clear_exception(env),
    }
}

pub fn saf_bridge_registered() -> bool {
    SAF_BRIDGE_CLASS.get().is_some() && JAVA_VM.get().is_some()
}

fn clear_exception(env: &mut JNIEnv) {
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_clear();
    }
}

/// One argument for a SafBridge static call.
pub enum SafArg<'a> {
    Str(&'a str),
    Bool(bool),
}

impl<'a> From<&'a str> for SafArg<'a> {
    fn from(s: &'a str) -> Self {
        SafArg::Str(s)
    }
}
impl From<bool> for SafArg<'_> {
    fn from(b: bool) -> Self {
        SafArg::Bool(b)
    }
}

type SafCallResult<T> = Result<T, (String, String)>;

fn unavailable<T>() -> SafCallResult<T> {
    Err((
        "root_unavailable".to_string(),
        "SAF bridge is not registered".to_string(),
    ))
}

/// Invoke a SafBridge static method returning a JSON String.
pub fn saf_call_string(method: &str, sig: &str, args: &[SafArg]) -> SafCallResult<String> {
    let (vm, class) = match (JAVA_VM.get(), SAF_BRIDGE_CLASS.get()) {
        (Some(vm), Some(class)) => (vm, class),
        _ => return unavailable(),
    };
    let mut env = vm
        .attach_current_thread()
        .map_err(|e| ("saf_error".to_string(), format!("attach thread: {e}")))?;
    let jstrings: Vec<JString> = args
        .iter()
        .filter_map(|a| match a {
            SafArg::Str(s) => env.new_string(s).ok(),
            SafArg::Bool(_) => None,
        })
        .collect();
    if jstrings.len() != args.iter().filter(|a| matches!(a, SafArg::Str(_))).count() {
        clear_exception(&mut env);
        return Err(("saf_error".to_string(), "failed to create Java string".to_string()));
    }
    let mut str_idx = 0;
    let jvalues: Vec<JValue> = args
        .iter()
        .map(|a| match a {
            SafArg::Str(_) => {
                let v = JValue::Object(&jstrings[str_idx]);
                str_idx += 1;
                v
            }
            SafArg::Bool(b) => JValue::Bool(*b as u8),
        })
        .collect();
    let result = env.call_static_method(class, method, sig, &jvalues);
    let value = match result {
        Ok(v) => v,
        Err(e) => {
            clear_exception(&mut env);
            return Err(("saf_error".to_string(), format!("SafBridge.{method}: {e}")));
        }
    };
    let obj: JObject = value
        .l()
        .map_err(|e| ("saf_error".to_string(), format!("SafBridge.{method} return: {e}")))?;
    if obj.is_null() {
        return Err(("saf_error".to_string(), format!("SafBridge.{method} returned null")));
    }
    let jstr = JString::from(obj);
    env.get_string(&jstr)
        .map(|s| s.into())
        .map_err(|e| ("saf_error".to_string(), format!("SafBridge.{method} string: {e}")))
}

/// Invoke a SafBridge static method returning an Int fd (-1 on failure).
/// A non-negative fd is `ParcelFileDescriptor.detachFd()` output and its
/// ownership passes to Rust (see saf.rs).
pub fn saf_call_int(method: &str, sig: &str, args: &[SafArg]) -> SafCallResult<i32> {
    let (vm, class) = match (JAVA_VM.get(), SAF_BRIDGE_CLASS.get()) {
        (Some(vm), Some(class)) => (vm, class),
        _ => return unavailable(),
    };
    let mut env = vm
        .attach_current_thread()
        .map_err(|e| ("saf_error".to_string(), format!("attach thread: {e}")))?;
    let jstrings: Vec<JString> = args
        .iter()
        .filter_map(|a| match a {
            SafArg::Str(s) => env.new_string(s).ok(),
            SafArg::Bool(_) => None,
        })
        .collect();
    if jstrings.len() != args.iter().filter(|a| matches!(a, SafArg::Str(_))).count() {
        clear_exception(&mut env);
        return Err(("saf_error".to_string(), "failed to create Java string".to_string()));
    }
    let mut str_idx = 0;
    let jvalues: Vec<JValue> = args
        .iter()
        .map(|a| match a {
            SafArg::Str(_) => {
                let v = JValue::Object(&jstrings[str_idx]);
                str_idx += 1;
                v
            }
            SafArg::Bool(b) => JValue::Bool(*b as u8),
        })
        .collect();
    let result = env.call_static_method(class, method, sig, &jvalues);
    match result {
        Ok(v) => v
            .i()
            .map_err(|e| ("saf_error".to_string(), format!("SafBridge.{method} return: {e}"))),
        Err(e) => {
            clear_exception(&mut env);
            Err(("saf_error".to_string(), format!("SafBridge.{method}: {e}")))
        }
    }
}

#[no_mangle]
pub extern "system" fn Java_com_nodeva_app_EngineBridge_nativeStart(
    mut env: JNIEnv,
    _class: JClass,
    config_json: JString,
) -> jstring {
    // Must happen here, on a Java thread with the app classloader.
    register_saf_bridge(&mut env);
    let json = from_jstring(&mut env, &config_json);
    let result = serde_json::from_str::<crate::config::Config>(&json)
        .map_err(|e| format!("config: {e}"))
        .and_then(crate::start_server);
    let out = match result {
        Ok(status) => status,
        Err(e) => serde_json::json!({ "running": false, "error": e }).to_string(),
    };
    to_jstring(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_nodeva_app_EngineBridge_nativeStop(
    mut env: JNIEnv,
    _class: JClass,
) -> jstring {
    let out = crate::stop_server()
        .unwrap_or_else(|e| serde_json::json!({ "running": false, "error": e }).to_string());
    to_jstring(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_nodeva_app_EngineBridge_nativeStatus(
    mut env: JNIEnv,
    _class: JClass,
) -> jstring {
    to_jstring(&mut env, &crate::status_json())
}

#[no_mangle]
pub extern "system" fn Java_com_nodeva_app_EngineBridge_nativeLogs(
    mut env: JNIEnv,
    _class: JClass,
) -> jstring {
    to_jstring(&mut env, &crate::logs_json())
}

/// Same JSON as `GET /api/v1/transfers`: `{transfers:[...]}`.
#[no_mangle]
pub extern "system" fn Java_com_nodeva_app_EngineBridge_nativeTransfers(
    mut env: JNIEnv,
    _class: JClass,
) -> jstring {
    to_jstring(&mut env, &crate::transfers_json())
}

/// Cancel one transfer by id. Returns `{ok, transfer}` or the standard
/// `{error:{code,message}}` envelope.
#[no_mangle]
pub extern "system" fn Java_com_nodeva_app_EngineBridge_nativeCancelTransfer(
    mut env: JNIEnv,
    _class: JClass,
    id: JString,
) -> jstring {
    let id = from_jstring(&mut env, &id);
    to_jstring(&mut env, &crate::cancel_transfer_json(&id))
}

/// Same JSON as `GET /api/v1/services`: `{services:[...], running}`.
#[no_mangle]
pub extern "system" fn Java_com_nodeva_app_EngineBridge_nativeServices(
    mut env: JNIEnv,
    _class: JClass,
) -> jstring {
    to_jstring(&mut env, &crate::services_json())
}

/// Start/stop one service: `nativeServiceAction(id, "start"|"stop")`.
/// Returns `{ok, service}` or the standard error envelope.
#[no_mangle]
pub extern "system" fn Java_com_nodeva_app_EngineBridge_nativeServiceAction(
    mut env: JNIEnv,
    _class: JClass,
    id: JString,
    action: JString,
) -> jstring {
    let id = from_jstring(&mut env, &id);
    let action = from_jstring(&mut env, &action);
    to_jstring(&mut env, &crate::service_action_json(&id, &action))
}

/// Hash the admin password chosen/generated during setup (Argon2id PHC).
/// The plaintext never leaves this call and is never stored.
#[no_mangle]
pub extern "system" fn Java_com_nodeva_app_EngineBridge_nativeHashPassword(
    mut env: JNIEnv,
    _class: JClass,
    password: JString,
) -> jstring {
    let pw = from_jstring(&mut env, &password);
    let out = crate::auth::hash_password(&pw).unwrap_or_default();
    to_jstring(&mut env, &out)
}

/// Personal Cloud dispatch for the Android UI: `nativeCloud(action,
/// payloadJson)` mirrors the /api/v1/cloud + /api/v1/sync payloads
/// (see `crate::cloud_json`). Owner-local, no HTTP session needed,
/// same pattern as nativeServices.
#[no_mangle]
pub extern "system" fn Java_com_nodeva_app_EngineBridge_nativeCloud(
    mut env: JNIEnv,
    _class: JClass,
    action: JString,
    payload_json: JString,
) -> jstring {
    let action = from_jstring(&mut env, &action);
    let payload = from_jstring(&mut env, &payload_json);
    to_jstring(&mut env, &crate::cloud_json(&action, &payload))
}

/// Live `cloud.network_state` update from ConnectivityManager:
/// wifi|unmetered|metered|offline|unknown.
#[no_mangle]
pub extern "system" fn Java_com_nodeva_app_EngineBridge_nativeSetNetworkState(
    mut env: JNIEnv,
    _class: JClass,
    state_name: JString,
) -> jstring {
    let state_name = from_jstring(&mut env, &state_name);
    to_jstring(&mut env, &crate::set_network_state_json(&state_name))
}

/// Phase 5 thermal status push from Android (`PowerManager`
/// thermal status 0..=6): `nativeSetThermalLevel(level)` returns a
/// JSON envelope with the stored level and effective policy. Kotlin:
/// `external fun nativeSetThermalLevel(level: Int): String`.
#[no_mangle]
pub extern "system" fn Java_com_nodeva_app_EngineBridge_nativeSetThermalLevel(
    mut env: JNIEnv,
    _class: JClass,
    level: jint,
) -> jstring {
    to_jstring(&mut env, &crate::set_thermal_level_json(level))
}
