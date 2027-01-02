#[path = "network.rs"]
mod network;
use serde_json::{json, Value};
const INVALID: &str = "版本号格式无效。";
const SOURCE: &str = "更新资产来源、大小或 SHA-256 校验信息无效。";
const BASE: &str = "https://github.com/Freeze7y/gpu-selector/releases";

// Equal-width decimal fields preserve numeric order without integer overflow.
type Key = (String, String, String, u8, String);
fn key(v: &Value) -> Option<Key> {
    let raw = v.as_str().filter(|s| s.len() <= 64)?;
    let text = raw.strip_prefix('v').unwrap_or(raw);
    let (core, pre) = text
        .split_once('-')
        .map_or((text, None), |(a, b)| (a, Some(b)));
    let mut fields = core.split('.');
    let mut field = || {
        let s = fields.next()?;
        if s.is_empty()
            || (s.len() > 1 && s.starts_with('0'))
            || !s.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        Some(format!("{s:0>64}"))
    };
    let (major, minor, patch) = (field()?, field()?, field()?);
    if fields.next().is_some() {
        return None;
    }
    let (stage, number) = if let Some(s) = pre {
        let (stage, tail) = ["alpha", "beta", "rc"]
            .iter()
            .enumerate()
            .find_map(|(i, p)| s.strip_prefix(*p).map(|t| (i as u8, t)))?;
        let n = if tail.is_empty() {
            "0"
        } else {
            tail.strip_prefix('.').unwrap_or(tail)
        };
        if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        (stage, n)
    } else {
        (3, "0")
    };
    Some((major, minor, patch, stage, format!("{number:0>64}")))
}

fn digest(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}
fn validate(info: &Value) -> Result<(), &'static str> {
    key(&info["version"]).ok_or(INVALID)?;
    let version = info["version"].as_str().ok_or(INVALID)?;
    let tag = format!("v{version}");
    let name = format!("GPUSelector-{tag}-windows-x64.exe");
    let hash = info["sha256"].as_str().ok_or(SOURCE)?;
    if version.starts_with('v')
        || info["tag_name"] != tag
        || info["asset_name"] != name
        || info["release_url"] != format!("{BASE}/tag/{tag}")
        || info["download_url"] != format!("{BASE}/download/{tag}/{name}")
        || !matches!(info["size"].as_u64(), Some(1..=268435456))
        || !digest(hash)
        || hash.bytes().any(|b| b.is_ascii_uppercase())
    {
        return Err(SOURCE);
    }
    Ok(())
}

fn select(release: &Value) -> Result<Value, &'static str> {
    let tag = release["tag_name"].as_str().ok_or(INVALID)?;
    let version = tag.strip_prefix('v').unwrap_or(tag);
    let name = format!("GPUSelector-v{version}-windows-x64.exe");
    let assets = release["assets"]
        .as_array()
        .ok_or("新版尚未提供完整的更新文件。")?;
    let mut matches = assets
        .iter()
        .filter(|a| a["name"] == name && a["state"] == "uploaded");
    let err = "新版尚未提供唯一、完整的 Windows x64 更新文件。";
    let asset = matches.next().ok_or(err)?;
    if matches.next().is_some() {
        return Err(err);
    }
    let hash = asset["digest"]
        .as_str()
        .and_then(|s| s.strip_prefix("sha256:"))
        .filter(|s| digest(s))
        .ok_or("GitHub 未提供有效的 SHA-256，已拒绝自动更新。")?;
    let info = json!({"version":version,"tag_name":tag,"release_url":release["html_url"],
        "asset_name":name,"download_url":asset["browser_download_url"],"size":asset["size"],"sha256":hash.to_ascii_lowercase()});
    validate(&info)?;
    Ok(info)
}

fn handle(input: &Value) -> Result<Value, &'static str> {
    match input["op"].as_str() {
        Some("key") => Ok(json!(key(&input["version"]).ok_or(INVALID)?)),
        Some("validate") => {
            validate(&input["info"])?;
            Ok(json!(true))
        }
        Some("select") => select(&input["release"]),
        Some("page") => {
            let current = key(&input["version"]).ok_or(INVALID)?;
            let stable = current.3 == 3;
            let mut best = current;
            let mut index = None;
            for (i, r) in input["releases"]
                .as_array()
                .ok_or("GitHub 更新列表格式无效。")?
                .iter()
                .enumerate()
            {
                let Some(k) = eligible(r, stable) else {
                    continue;
                };
                if k > best {
                    best = k;
                    index = Some(i)
                }
            }
            Ok(json!(index))
        }
        _ => Err("更新信息无效。"),
    }
}

pub fn run(input: &Value) -> Value {
    match handle(input) {
        Ok(value) => json!({"value":value}),
        Err(error) => json!({"error":error}),
    }
}

fn eligible(r: &Value, stable: bool) -> Option<Key> {
    if r["draft"] != false {
        return None;
    }
    let k = key(&r["tag_name"])?;
    if stable && (k.3 != 3 || r["prerelease"] != false) {
        return None;
    }
    Some(k)
}
