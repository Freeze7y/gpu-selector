use serde_json::{json, Value};

fn trim(s: &str) -> &str {
    // Python str.strip also accepts ASCII information separators.
    s.trim_matches(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
}

fn adapter(s: &str) -> Option<String> {
    let mut parts = s.split('&');
    let (vendor, device, sub) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some()
        || vendor.len() != 4
        || device.len() != 4
        || !(1..=8).contains(&sub.len())
        || ![vendor, device, sub]
            .iter()
            .all(|s| s.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return None;
    }
    let sub = u32::from_str_radix(sub, 16).ok()?;
    Some(format!("{vendor}&{device}&{sub:X}").to_ascii_uppercase())
}

pub fn run(input: &Value) -> Value {
    let Some(raw) = input["raw"].as_str() else {
        return Value::Null;
    };
    let merge = match input["action"].as_str() {
        Some("merge") => true,
        Some("parse") => false,
        _ => return Value::Null,
    };
    let mut retained = String::new();
    let mut modes = Vec::new();
    let mut specific = Vec::new();
    for field in raw.split(';').filter(|f| !f.is_empty()) {
        let mut parts = field.splitn(2, '=');
        let key = trim(parts.next().unwrap());
        let target = if key.eq_ignore_ascii_case("GpuPreference") {
            &mut modes
        } else if key.eq_ignore_ascii_case("SpecificAdapter") {
            &mut specific
        } else {
            if merge {
                retained.push_str(field);
                retained.push(';');
            }
            continue;
        };
        if !merge {
            let Some(value) = parts.next() else {
                return json!([null, "格式异常的 GPU 偏好"]);
            };
            target.push(trim(value));
        }
    }
    if merge {
        let pref = &input["preference"];
        match pref.as_u64() {
            Some(0) => (),
            Some(mode @ 1..=2) => retained.push_str(&format!("GpuPreference={mode};")),
            _ => {
                let Some(id) = pref.as_str().and_then(adapter) else {
                    return Value::Null;
                };
                retained.push_str(&format!("SpecificAdapter={id};GpuPreference=1073741824;"));
            }
        }
        // Wrap deletion so Python can distinguish it from an unavailable DLL.
        return json!({"value": (!retained.is_empty()).then_some(retained)});
    }
    if !specific.is_empty() {
        if specific.len() == 1 && modes == ["1073741824"] {
            if let Some(id) = adapter(specific[0]) {
                return json!([id, format!("指定显卡 · {id}")]);
            }
        }
        return json!([null, "Windows 指定 GPU（自定义）"]);
    }
    match modes.as_slice() {
        [] | ["0"] => json!([0, null]),
        ["1"] => json!([1, null]),
        ["2"] => json!([2, null]),
        _ => json!([null, "未知或重复的 GPU 偏好"]),
    }
}
