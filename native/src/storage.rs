use serde_json::{json, Value as V};
use std::{
    collections::HashSet,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::Path,
};
fn read(path: &Path, limit: u64) -> Result<V, String> {
    let mut buf = vec![];
    File::open(path)
        .and_then(|f| f.take(limit + 1).read_to_end(&mut buf))
        .map_err(|e| e.to_string())?;
    if buf.len() as u64 > limit {
        return Err("文件过大".into());
    }
    serde_json::from_slice(&buf).map_err(|e| e.to_string())
}
fn save(path: &Path, v: &V, limit: usize, exclusive: bool) -> Result<V, String> {
    let bytes = serde_json::to_vec_pretty(v).map_err(|e| e.to_string())?;
    if bytes.len() > limit {
        return Err("文件超过读取上限，未保存。".into());
    }
    let parent = path.parent().ok_or("保存目录无效")?;
    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let tmp = if exclusive {
        path.to_owned()
    } else {
        parent.join(format!(
            "gpu-{}-{}-{}.tmp",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ))
    };
    let mut file = File::create_new(&tmp).map_err(|e| e.to_string())?;
    let result = file.write_all(&bytes).and_then(|_| file.sync_all());
    drop(file);
    let result = result.and_then(|_| {
        if exclusive {
            Ok(())
        } else {
            fs::rename(&tmp, path)
        }
    });
    if let Err(e) = result {
        let _ = fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    Ok(json!(true))
}
fn reboot(saved: &V, current: &V) -> Result<V, String> {
    if saved["schema"] != 1 {
        return Err("重启记录版本无效".into());
    }
    let old = &saved["marker"];
    for m in [old, current] {
        for k in ["boot_utc", "uptime_ms", "observed_utc"] {
            if !m[k].as_f64().is_some_and(|n| n.is_finite() && n >= 0.) {
                return Err("重启记录时间无效".into());
            }
        }
    }
    let (state, text) =
        if current["uptime_ms"].as_f64().unwrap() + 1000. < old["uptime_ms"].as_f64().unwrap() {
            (
                "restarted",
                "已检测到 OpenGL 修改后的系统重新启动；可再次运行渲染探针。",
            )
        } else if (current["boot_utc"].as_f64().unwrap() - old["boot_utc"].as_f64().unwrap()).abs()
            <= 120.
        {
            (
            "pending",
            "OpenGL 修改后尚未检测到重启。请使用 Windows“重启”；睡眠或快速启动关机不算完整重启。",
        )
        } else {
            (
                "unknown",
                "启动时间或系统时钟发生变化，无法可靠确认是否已重启；请重启后再实测渲染器。",
            )
        };
    Ok(json!({"state":state,"text":text}))
}
fn scheme(i: &V) -> Result<V, String> {
    let p = &i["profile"];
    if p["schema"] != 1 {
        return Err("不支持的方案格式。".into());
    }
    if p["fingerprint"] != i["fingerprint"] {
        return Err("当前用户、电脑、显卡或驱动与方案不匹配。请重新检查并保存新方案。".into());
    }
    for key in ["dx", "gl"] {
        if p[key].is_null() {
            continue;
        }
        let id = p[key].as_str().ok_or("方案的显卡目标格式无效。")?;
        if key == "dx" && id == "auto" {
            continue;
        }
        if !i["keys"].as_array().unwrap().contains(&p[key]) {
            return Err(format!(
                "方案的 {} 显卡不在当前设备列表中。",
                if key == "dx" { "DirectX" } else { "OpenGL" }
            ));
        }
    }
    let apps = p["apps"]
        .as_array()
        .filter(|a| a.len() <= 450)
        .ok_or("方案应用列表无效或超过 450 项。")?;
    let mut seen = HashSet::new();
    for item in apps {
        if !item
            .as_object()
            .is_some_and(|o| o.len() == 2 && o.contains_key("preference") && o.contains_key("path"))
        {
            return Err("方案应用字段无效。".into());
        }
        let path = item["path"]
            .as_str()
            .ok_or("请选择完整路径的 .exe 文件。")?;
        if !seen.insert(path.to_lowercase()) {
            return Err("方案包含重复应用路径。".into());
        }
        if let Some(did) = item["preference"].as_str() {
            if i["options"].get(did).is_none() {
                return Err("方案指定的应用显卡缺失或标识重复。".into());
            }
        } else if !matches!(item["preference"].as_u64(), Some(0..=2)) {
            return Err("不支持的应用 GPU 偏好。".into());
        }
    }
    if apps.is_empty() && p["gl"].is_null() && p["dx"].is_null() {
        return Err("方案没有任何设置。".into());
    }
    Ok(json!(true))
}
fn handle(i: &V) -> Result<V, String> {
    let path = Path::new(i["path"].as_str().unwrap_or(""));
    match i["op"].as_str().unwrap_or("") {
        "bat" => crate::files::bat(i),
        "scheme" => scheme(i),
        "settings" => {
            let mut v = read(path, 65536)?;
            if !v.is_object() {
                return Err("设置格式无效".into());
            }
            if !matches!(v["theme"].as_str(), Some("dark" | "light")) {
                v["theme"] = json!("dark")
            }
            v["font_size"] = json!(v["font_size"].as_i64().unwrap_or(10).clamp(9, 14));
            Ok(v)
        }
        "save_settings" => save(path, &i["data"], 65536, false),
        "save_profile" => save(path, &i["data"], 1048576, true),
        "save_reboot" => save(path, &i["data"], 16384, false),
        "reboot" => reboot(&read(path, 16384)?, &i["marker"]),
        "log" => {
            let mut line = serde_json::to_vec(&i["data"]).map_err(|e| e.to_string())?;
            line.push(10);
            OpenOptions::new()
                .append(true)
                .create(true)
                .open(path)
                .and_then(|mut f| f.write_all(&line))
                .map_err(|e| e.to_string())?;
            Ok(json!(true))
        }
        "trash" => {
            let snap = &i["snapshot"];
            let dir = Path::new(snap["backup_dir"].as_str().ok_or("备份目录无效")?);
            if snap != &i["current"]
                || path.parent() != Some(dir)
                || !path
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("json"))
                || path.file_name().unwrap().to_string_lossy().contains(':')
            {
                return Err(
                    "确认期间备份文件或目录发生变化，已停止清除；请刷新后重新选择。".into(),
                );
            }
            use std::os::windows::fs::MetadataExt;
            let f = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
            let d = fs::symlink_metadata(dir).map_err(|e| e.to_string())?;
            if !f.is_file()
                || !d.is_dir()
                || (f.file_attributes() | d.file_attributes()) & 1024 != 0
                || f.len() != snap["stat"]["size"].as_u64().unwrap_or(u64::MAX)
            {
                return Err("备份文件发生变化，已停止清除。".into());
            }
            Ok(json!(true))
        }
        _ => Err("操作无效".into()),
    }
}
pub fn run(i: &V) -> V {
    match handle(i) {
        Ok(v) => json!({"data":v}),
        Err(e) => json!({"error":e}),
    }
}
