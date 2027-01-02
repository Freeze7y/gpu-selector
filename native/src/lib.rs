mod core;
mod files;
mod installer;
mod prefs;
mod probes;
mod storage;
mod system;
mod update;
use serde_json::{json, Value};
use std::ffi::{c_char, CString};

fn dx(input: &Value) -> Value {
    let current = input["current"].as_str().unwrap_or("");
    let mut fields = Vec::new();
    let mut target = None;
    let mut swap = false;
    for field in current.split(';').filter(|s| !s.is_empty()) {
        let (key, val) = field.split_once('=').unwrap_or((field, ""));
        if key.trim().eq_ignore_ascii_case("HighPerfAdapter") {
            target.get_or_insert(val.trim());
        } else {
            swap |= key.trim().eq_ignore_ascii_case("SwapEffectUpgradeEnable");
            fields.push(field);
        }
    }
    if let Some(did) = input["did"].as_str() {
        if !swap {
            fields.push("SwapEffectUpgradeEnable=0");
        }
        json!(format!("HighPerfAdapter={};{};", did, fields.join(";")))
    } else {
        json!(target.unwrap_or("").to_uppercase())
    }
}

// The caller owns the returned string until gpu_free. Never unwind across ctypes.
#[no_mangle]
pub unsafe extern "C" fn gpu_call(ptr: *const u8, len: usize) -> *mut c_char {
    std::panic::catch_unwind(|| {
        let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
        let (name, input): (String, Value) = serde_json::from_slice(bytes).ok()?;
        let result = match name.as_str() {
            "prefs" => prefs::run(&input),
            "dx" => dx(&input),
            "update" => update::run(&input),
            "installer" => installer::run(&input),
            "storage" => storage::run(&input),
            "core" => core::run(&input),
            "system" => system::run(&input),
            "probes" => probes::run(&input),
            _ => return None,
        };
        Some(CString::new(result.to_string()).ok()?.into_raw())
    })
    .ok()
    .flatten()
    .unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub unsafe extern "C" fn gpu_free(ptr: *mut c_char) {
    if !ptr.is_null() {
        drop(unsafe { CString::from_raw(ptr) });
    }
}
