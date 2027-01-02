use serde_json::{json, Value};
use std::{
    ffi::{c_char, c_void, CString},
    fs,
    io::{self, Write},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    time::{Duration, Instant},
};

type H = *mut c_void;
type W = *const u16;
type Cancel = extern "C" fn() -> i32;
type Result<T> = std::result::Result<T, String>;

struct Deadline(Instant, Cancel);
impl Deadline {
    fn remaining(&self) -> Result<i32> {
        if (self.1)() != 0 {
            return Err("已取消更新操作。".into());
        }
        let ms = self
            .0
            .checked_duration_since(Instant::now())
            .ok_or("网络请求超时，请稍后重试。")?
            .as_millis();
        Ok(ms.clamp(1, 15000) as i32)
    }
}

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryExW(name: W, file: H, flags: u32) -> H;
    fn GetProcAddress(module: usize, name: *const u8) -> *const ();
    fn FreeLibrary(module: usize) -> i32;
}
struct Module(usize);
impl Drop for Module {
    fn drop(&mut self) {
        unsafe {
            FreeLibrary(self.0);
        }
    }
}
struct Handle(H, unsafe extern "system" fn(H) -> i32);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            (self.1)(self.0);
        }
    }
}
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
fn failed() -> String {
    format!(
        "HTTPS 请求失败（Windows 错误 {}）。",
        io::Error::last_os_error().raw_os_error().unwrap_or(0)
    )
}
fn require(success: i32) -> Result<()> {
    if success == 0 {
        Err(failed())
    } else {
        Ok(())
    }
}

// Keep the module alive until every request handle has been closed.
fn request(
    host: &str,
    path: &str,
    time: &Deadline,
    mut consume: impl FnMut(&[u8]) -> Result<()>,
) -> Result<Option<String>> {
    unsafe {
        let library = LoadLibraryExW(wide("winhttp.dll").as_ptr(), null_mut(), 0x800); // System32 only
        if library.is_null() {
            return Err(failed());
        }
        let library = Module(library as usize);
        macro_rules! bind {
 ($name:ident,($($arg:ty),*) -> $ret:ty)=>{{
 let ptr=GetProcAddress(library.0,concat!(stringify!($name),"\0").as_ptr());
 if ptr.is_null(){return Err(failed())}
 std::mem::transmute::<*const (),unsafe extern "system" fn($($arg),*)->$ret>(ptr)
 }};
 }
        let open = bind!(WinHttpOpen,(W,u32,W,W,u32)->H);
        let connect = bind!(WinHttpConnect,(H,W,u16,u32)->H);
        let get = bind!(WinHttpOpenRequest,(H,W,W,W,W,*const W,u32)->H);
        let timeouts = bind!(WinHttpSetTimeouts,(H,i32,i32,i32,i32)->i32);
        let set = bind!(WinHttpSetOption,(H,u32,*const u32,u32)->i32);
        let send = bind!(WinHttpSendRequest,(H,W,u32,H,u32,u32,usize)->i32);
        let receive = bind!(WinHttpReceiveResponse,(H,H)->i32);
        let query = bind!(WinHttpQueryHeaders,(H,u32,W,H,*mut u32,H)->i32);
        let read = bind!(WinHttpReadData,(H,H,u32,*mut u32)->i32);
        let close = bind!(WinHttpCloseHandle,(H)->i32);
        let handle = |h: H| {
            if h.is_null() {
                Err(failed())
            } else {
                Ok(Handle(h, close))
            }
        };
        let option = |h, number, value| require(set(h, number, &value, 4));
        let t = time.remaining()?;
        let session = handle(open(
            wide("GPUSelector-Updater/1.0").as_ptr(),
            4,
            null(),
            null(),
            0,
        ))?;
        require(timeouts(session.0, t, t, t, t))?;
        option(session.0, 4, 1)?; // CONNECT_RETRIES
        option(session.0, 84, 0x800)?; // TLS 1.2
        option(session.0, 88, 0)?; // REDIRECT_POLICY_NEVER
        let connection = handle(connect(session.0, wide(host).as_ptr(), 443, 0))?;
        let req = handle(get(
            connection.0,
            wide("GET").as_ptr(),
            wide(path).as_ptr(),
            null(),
            null(),
            null(),
            0x800000,
        ))?;
        option(req.0, 77, 2)?; // AUTOLOGON_SECURITY_LEVEL_HIGH
        option(req.0, 63, 4)?; // DISABLE_AUTHENTICATION
        let headers =
            wide("Accept: application/vnd.github+json\r\nX-GitHub-Api-Version: 2022-11-28\r\n");
        time.remaining()?;
        require(send(
            req.0,
            headers.as_ptr(),
            headers.len() as u32 - 1,
            null_mut(),
            0,
            0,
            0,
        ))?;
        option(req.0, 6, time.remaining()? as u32)?;
        require(receive(req.0, null_mut()))?;
        time.remaining()?;
        let mut status = 0u32;
        let mut len = 4;
        require(query(
            req.0,
            19 | 0x20000000,
            null(),
            (&mut status as *mut u32).cast(),
            &mut len,
            null_mut(),
        ))?;
        if status != 200 {
            if host == "api.github.com" {
                return Err(format!(
                    "GitHub 检查失败（HTTP {status}，可能是网络限制或请求频率限制）。"
                ));
            }
            if !matches!(status, 301 | 302 | 303 | 307 | 308) {
                return Err(format!("更新下载失败（HTTP {status}）。"));
            }
            let mut location = vec![0u16; 16384];
            len = 32768;
            require(query(
                req.0,
                33,
                null(),
                location.as_mut_ptr().cast(),
                &mut len,
                null_mut(),
            ))?;
            return String::from_utf16(&location[..len as usize / 2])
                .map(Some)
                .map_err(|_| "更新重定向地址无效。".into());
        }
        let mut buffer = vec![0u8; 65536];
        loop {
            option(req.0, 6, time.remaining()? as u32)?;
            let mut n = 0;
            require(read(
                req.0,
                buffer.as_mut_ptr().cast(),
                buffer.len() as u32,
                &mut n,
            ))?;
            time.remaining()?;
            if n == 0 {
                return Ok(None);
            }
            consume(&buffer[..n as usize])?;
        }
    }
}

fn check(input: &Value, time: &Deadline) -> Result<Value> {
    let mut best = super::key(&input["version"]).ok_or(super::INVALID)?;
    let stable = best.3 == 3;
    let mut candidate = None;
    for page in 1..=10 {
        let mut body = Vec::new();
        request(
            "api.github.com",
            &format!("/repos/Freeze7y/gpu-selector/releases?per_page=100&page={page}"),
            time,
            |bytes| {
                if body.len() + bytes.len() > 4194304 {
                    return Err("GitHub 更新信息超过大小限制。".into());
                }
                body.extend_from_slice(bytes);
                Ok(())
            },
        )?;
        let releases: Value =
            serde_json::from_slice(&body).map_err(|_| "GitHub 返回的更新信息不是有效 JSON。")?;
        let releases = releases.as_array().ok_or("GitHub 更新列表格式无效。")?;
        time.remaining()?;
        for release in releases {
            if let Some(k) = super::eligible(release, stable) {
                if k > best {
                    best = k;
                    candidate = Some(release.clone());
                }
            }
        }
        if releases.len() < 100 {
            return candidate
                .as_ref()
                .map(super::select)
                .transpose()
                .map(|v| v.unwrap_or(Value::Null))
                .map_err(String::from);
        }
    }
    Err("GitHub 更新列表过长，无法确认最新版本。".into())
}

fn redirect(url: &str, previous: &str) -> Result<(String, String)> {
    let err = "拒绝跳转到非 GitHub 更新下载服务器。";
    if url
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || matches!(c, '\\' | '#'))
    {
        return Err(err.into());
    }
    let (authority, path) = if url.starts_with('/') && !url.starts_with("//") {
        (previous, url.to_string())
    } else {
        let s = url
            .strip_prefix("https://")
            .or_else(|| url.strip_prefix("//"))
            .ok_or(err)?;
        let (host, tail) = s.split_once('/').unwrap_or((s, ""));
        (host, format!("/{tail}"))
    };
    let host = authority
        .strip_suffix(":443")
        .unwrap_or(authority)
        .to_ascii_lowercase();
    if !matches!(
        host.as_str(),
        "release-assets.githubusercontent.com" | "objects.githubusercontent.com"
    ) {
        return Err(err.into());
    }
    Ok((host, path))
}

struct Partial(PathBuf);
impl Drop for Partial {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}
fn save(e: io::Error) -> String {
    format!("无法保存更新文件：{e}")
}
fn download(input: &Value, time: &Deadline) -> Result<Value> {
    let info = &input["info"];
    super::validate(info)?;
    let installed = super::key(&input["version"]).ok_or(super::INVALID)?;
    let available = super::key(&info["version"]).ok_or(super::INVALID)?;
    if available <= installed {
        return Err("拒绝下载相同版本或更旧版本。".into());
    }
    if installed.3 == 3 && available.3 != 3 {
        return Err("正式版本不会自动更新到测试版本。".into());
    }
    time.remaining()?;
    let dir = Path::new(input["directory"].as_str().ok_or(super::SOURCE)?);
    fs::create_dir_all(dir).map_err(save)?;
    let destination = dir.join(info["asset_name"].as_str().ok_or(super::SOURCE)?);
    let size = info["size"].as_u64().ok_or(super::SOURCE)?;
    let mut host = "github.com".to_string();
    let mut path = info["download_url"]
        .as_str()
        .and_then(|s| s.strip_prefix("https://github.com"))
        .ok_or(super::SOURCE)?
        .to_string();
    let tmp = dir.join(format!(
        ".gpu-update-{}-{:?}.part",
        std::process::id(),
        std::thread::current().id()
    ));
    let guard;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .share_mode(1)
        .open(&tmp)
        .map_err(save)?;
    guard = Partial(tmp);
    let mut count = 0;
    for _ in 0..6 {
        let location = request(&host, &path, time, |bytes| {
            count += bytes.len() as u64;
            if count > size {
                return Err("更新文件大小超过 GitHub 声明。".into());
            }
            file.write_all(bytes).map_err(save)
        })?;
        if let Some(url) = location {
            let next = redirect(&url, &host)?;
            if next.0 == host && next.1 == path {
                return Err("拒绝跳转到非 GitHub 更新下载服务器。".into());
            }
            (host, path) = next;
            continue;
        }
        file.sync_all().map_err(save)?;
        if count != size || crate::files::digest(&guard.0)? != info["sha256"] {
            return Err("更新文件大小或 SHA-256 不一致，已删除下载文件。".into());
        }
        time.remaining()?;
        drop(file);
        fs::rename(&guard.0, &destination).map_err(save)?;
        return Ok(json!(destination));
    }
    Err("更新下载重定向次数过多。".into())
}

// Synchronous only. Python retains the callback until this call returns.
#[no_mangle]
pub unsafe extern "C" fn gpu_update(ptr: *const u8, len: usize, cancel: Cancel) -> *mut c_char {
    std::panic::catch_unwind(|| {
        let input: Value =
            serde_json::from_slice(unsafe { std::slice::from_raw_parts(ptr, len) }).ok()?;
        let deadline = |seconds| Deadline(Instant::now() + Duration::from_secs(seconds), cancel);
        let result = match input["op"].as_str() {
            Some("check") => check(&input, &deadline(60)),
            Some("download") => download(&input, &deadline(300)),
            _ => return None,
        };
        let response = match result {
            Ok(value) => json!({"value":value}),
            Err(error) => json!({"error":error}),
        };
        Some(CString::new(response.to_string()).ok()?.into_raw())
    })
    .ok()
    .flatten()
    .unwrap_or(null_mut())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn restrict_redirects() {
        assert!(redirect(
            "https://release-assets.githubusercontent.com/file?sig=abc",
            "github.com"
        )
        .is_ok());
        for url in [
            "http://objects.githubusercontent.com/a",
            "https://objects.githubusercontent.com.evil/a",
            "https://user@objects.githubusercontent.com/a",
            "https://objects.githubusercontent.com:80/a",
            "/other",
        ] {
            assert!(redirect(url, "github.com").is_err())
        }
    }
}
