//! Android glue that cannot go through UniFFI: handing the JVM and the app
//! `Context` to `ndk-context` (cpal's AAudio backend needs them), and routing
//! logs to logcat.

#![allow(unsafe_code)]

use jni_sys::{JNI_OK, JNIEnv, JavaVM, jclass, jobject};
use std::ffi::{c_char, c_void};
use std::sync::Once;

static INIT: Once = Once::new();

/// `dev.tonearm.app.NativeBridge.initContext(Context)`; called once from
/// `Application.onCreate` before the first `Core` is created.
///
/// # Safety
/// Called by the JVM with a valid `JNIEnv` and an application `Context`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_dev_tonearm_app_NativeBridge_initContext(
    env: *mut JNIEnv,
    _class: jclass,
    context: jobject,
) {
    INIT.call_once(|| {
        // SAFETY: `env` is the JNIEnv the JVM passed to this native method;
        // the function table pointers are valid for its lifetime.
        unsafe {
            let fns = &**env;
            let mut vm: *mut JavaVM = std::ptr::null_mut();
            let Some(get_vm) = fns.GetJavaVM else { return };
            if get_vm(env, &mut vm) != JNI_OK {
                return;
            }
            let Some(new_global) = fns.NewGlobalRef else {
                return;
            };
            // A global reference keeps the application context alive for the process.
            let ctx = new_global(env, context);
            ndk_context::initialize_android_context(vm as *mut c_void, ctx as *mut c_void);
        }
    });
}

pub fn init_logging() {
    static LOG: Once = Once::new();
    LOG.call_once(|| {
        // `adb shell setprop debug.tonearm.verbose 1`, then restart the app:
        // debug lines too (stream requests, seeks, buffering).
        let level = if property("debug.tonearm.verbose").is_some_and(|v| v == "1") {
            log::LevelFilter::Debug
        } else {
            log::LevelFilter::Info
        };
        android_logger::init_once(
            android_logger::Config::default()
                .with_max_level(level)
                .with_tag("tonearm"),
        );
        // tracing's `log` feature forwards the core's events to this logger.
    });
}

/// An Android system property (`getprop`), if set.
fn property(name: &str) -> Option<String> {
    unsafe extern "C" {
        fn __system_property_get(name: *const c_char, value: *mut c_char) -> i32;
    }
    let name = std::ffi::CString::new(name).ok()?;
    // PROP_VALUE_MAX is 92.
    let mut buf = [0 as c_char; 92];
    // SAFETY: `name` is NUL-terminated and `buf` holds PROP_VALUE_MAX bytes.
    let n = unsafe { __system_property_get(name.as_ptr(), buf.as_mut_ptr()) };
    if n <= 0 {
        return None;
    }
    // SAFETY: the call wrote a NUL-terminated value into `buf`.
    let v = unsafe { std::ffi::CStr::from_ptr(buf.as_ptr()) };
    Some(v.to_string_lossy().into_owned())
}
