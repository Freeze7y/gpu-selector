use serde_json::{json, Value as V};
use std::{
    env,
    ffi::c_void,
    fs::{self, File},
    io::{self, Write},
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{self, Child, Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};
type R<T = ()> = Result<T, Box<dyn std::error::Error>>;
type Handle = isize;
#[link(name = "kernel32")]
extern "system" {
    fn OpenProcess(mask: u32, inherit: i32, pid: u32) -> Handle;
    fn CloseHandle(h: Handle) -> i32;
    fn WaitForSingleObject(h: Handle, ms: u32) -> u32;
    fn QueryFullProcessImageNameW(h: Handle, flags: u32, p: *mut u16, n: *mut u32) -> i32;
    fn GetFileInformationByHandleEx(h: Handle, class: u32, p: *mut c_void, n: u32) -> i32;
    fn GetSystemTime(time: *mut [u16; 8]);
}
#[link(name = "bcrypt")]
extern "system" {
    fn BCryptGenRandom(h: Handle, p: *mut u8, n: u32, flags: u32) -> i32;
}
fn check(ok: bool, msg: &str) -> R {
    if ok {
        Ok(())
    } else {
        Err(msg.to_owned().into())
    }
}
fn s<'a>(v: &'a V, k: &str) -> R<&'a str> {
    v[k].as_str().ok_or_else(|| "更新任务字段无效。".into())
}
fn path<'a>(v: &'a V, k: &str) -> R<&'a Path> {
    Ok(Path::new(s(v, k)?))
}
fn hash(p: &Path) -> R<V> {
    Ok(crate::files::digest(p)?)
}
fn hex(x: &str, n: usize) -> bool {
    x.len() == n
        && x.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}
fn regular(p: &Path) -> R<V> {
    let f = File::options()
        .read(true)
        .custom_flags(0x00200000)
        .open(p)?;
    let m = f.metadata()?;
    check(
        m.is_file() && m.file_attributes() & 0x400 == 0,
        "更新文件必须是普通文件，不能是目录、符号链接或重解析点。",
    )?;
    let mut id = [0u64; 3];
    // FILE_ID_INFO matches Python's Windows st_dev and st_ino.
    if unsafe {
        GetFileInformationByHandleEx(f.as_raw_handle() as isize, 18, id.as_mut_ptr().cast(), 24)
    } == 0
    {
        return Err(io::Error::last_os_error().into());
    }
    check(id[2] == 0, "当前卷的文件标识超出更新协议支持范围。")?;
    Ok(
        json!({"device":id[0],"inode":id[1],"size":m.len(),"mtime_ns":(m.last_write_time() as i128-116444736000000000)*100}),
    )
}
fn verified(p: &Path, h: &V) -> R {
    regular(p)?;
    check(hash(p)? == *h, "更新文件或旧版备份校验失败。")
}
fn copy(src: &Path, dst: &Path) -> R {
    let mut out = File::create_new(dst)?;
    io::copy(&mut File::open(src)?, &mut out)?;
    out.sync_all()?;
    Ok(())
}
fn write(p: &Path, v: &V) -> R {
    let tmp = p.with_extension("json.tmp");
    let mut f = File::create_new(&tmp)?;
    f.write_all(&serde_json::to_vec_pretty(v)?)?;
    f.sync_all()?;
    drop(f);
    fs::rename(tmp, p)?;
    Ok(())
}
fn read(p: &Path) -> R<V> {
    check(
        regular(p)?["size"].as_u64().unwrap_or(u64::MAX) <= 65536,
        "更新记录过大。",
    )?;
    let v: V = serde_json::from_slice(&fs::read(p)?)?;
    check(v.is_object(), "更新记录格式无效。")?;
    Ok(v)
}
fn marker(j: &V, k: &str, mut v: V) -> R {
    v["id"] = j["id"].clone();
    write(&path(j, "job_dir")?.join(k), &v)
}
fn cancelled(j: &V) -> R {
    check(
        !path(j, "job_dir")?.join("cancel.json").try_exists()?,
        "更新已取消，保留原程序。",
    )
}
fn wait(j: &V, n: u64, msg: &str, mut poll: impl FnMut() -> R<Option<V>>) -> R<V> {
    let start = Instant::now();
    loop {
        cancelled(j)?;
        if let Some(v) = poll()? {
            return Ok(v);
        }
        check(
            start.elapsed() < Duration::from_secs(n),
            &format!("{msg}超时。"),
        )?;
        sleep(Duration::from_millis(100))
    }
}
fn handshake(j: &V, k: &str, n: u64, msg: &str, mut child: Option<&mut Child>) -> R<V> {
    let p = path(j, "job_dir")?.join(k);
    wait(j, n, msg, || {
        if let Some(c) = child.as_mut() {
            check(c.try_wait()?.is_none(), &format!("{msg}：进程提前退出。"))?
        }
        if !p.try_exists()? {
            return Ok(None);
        }
        let v = read(&p)?;
        check(v["id"] == j["id"], "更新握手记录不匹配。")?;
        Ok(Some(v))
    })
}
struct Process(Handle);
impl Drop for Process {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}
impl Process {
    fn exited(&self) -> R<bool> {
        match unsafe { WaitForSingleObject(self.0, 0) } {
            0 => Ok(true),
            258 => Ok(false),
            _ => Err(io::Error::last_os_error().into()),
        }
    }
    fn live(pid: &V, exe: &Path) -> R<Self> {
        let id = u32::try_from(pid.as_u64().ok_or("进程标识无效。")?)?;
        let h = unsafe { OpenProcess(0x101000, 0, id) };
        if h == 0 {
            return Err(io::Error::last_os_error().into());
        }
        let proc = Self(h);
        let mut buf = vec![0u16; 32768];
        let mut len = 32768;
        if unsafe { QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len) } == 0 {
            return Err(io::Error::last_os_error().into());
        }
        check(
            Path::new(&String::from_utf16(&buf[..len as usize])?).canonicalize()?
                == exe.canonicalize()?
                && !proc.exited()?,
            "更新进程身份不匹配或已经退出。",
        )?;
        Ok(proc)
    }
}
fn command(p: &Path) -> Command {
    let mut cmd = Command::new(p);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(0x08000000);
    cmd
}
fn launch(j: &V, flag: Option<&str>) -> R<Child> {
    let helper = flag == Some("--apply-update");
    let exe = path(j, if helper { "downloaded" } else { "target" })?;
    let dir = path(j, "job_dir")?;
    let mut cmd = command(exe);
    cmd.current_dir(if helper {
        dir
    } else {
        exe.parent().ok_or("程序目录无效。")?
    })
    .env("PYINSTALLER_RESET_ENVIRONMENT", "1")
    .env("GPU_SELECTOR_DATA_DIR", path(j, "data_dir")?);
    if let Some(f) = flag {
        cmd.arg(f).arg(dir.join("job.json"));
    }
    Ok(cmd.spawn()?)
}
fn await_exit(c: &mut Child) -> R<bool> {
    let start = Instant::now();
    loop {
        if let Some(status) = c.try_wait()? {
            return Ok(status.success());
        }
        check(start.elapsed() < Duration::from_secs(10), "关闭进程超时。")?;
        sleep(Duration::from_millis(100))
    }
}
fn stop(c: &mut Child) -> R {
    if c.try_wait()?.is_some() {
        return Ok(());
    }
    let kill = PathBuf::from(env::var_os("SystemRoot").ok_or("缺少系统目录。")?)
        .join("System32/taskkill.exe");
    let mut killer = command(&kill)
        .args(["/PID", &c.id().to_string(), "/T", "/F"])
        .spawn()?;
    check(
        await_exit(&mut killer)? || c.try_wait()?.is_some(),
        "无法关闭本次启动的新版本；保留备份，停止自动回滚。",
    )?;
    await_exit(c)?;
    Ok(())
}
fn sibling(t: &Path, id: &str, kind: &str) -> R<PathBuf> {
    let name = t.file_name().ok_or("更新任务路径无效。")?.to_string_lossy();
    Ok(t.with_file_name(format!(".{name}.{kind}-{id}.exe")))
}
fn exe(p: &Path) -> bool {
    p.extension().is_some_and(|x| x.eq_ignore_ascii_case("exe"))
}
fn load(p: &Path) -> R<V> {
    let j = read(p)?;
    let id = s(&j, "id")?;
    check(j["schema"] == 1 && hex(id, 32), "更新任务版本或标识无效。")?;
    for k in [
        "data_dir",
        "job_dir",
        "target",
        "downloaded",
        "staged",
        "backup",
    ] {
        check(path(&j, k)?.is_absolute(), "更新任务路径无效。")?
    }
    let d = path(&j, "job_dir")?;
    let t = path(&j, "target")?;
    check(
        p.canonicalize()? == d.join("job.json").canonicalize()?
            && d == path(&j, "data_dir")?.join("updates").join(id)
            && path(&j, "backup")? == d.join("previous.exe")
            && path(&j, "staged")? == sibling(t, id, "update")?
            && exe(t)
            && path(&j, "downloaded")? != t,
        "更新任务包含不匹配的文件位置。",
    )?;
    for dir in [d, d.parent().ok_or("更新目录无效。")?] {
        directory(dir)?
    }
    check(
        hex(s(&j, "sha256")?, 64) && hex(s(&j, "old_sha256")?, 64),
        "更新任务校验值无效。",
    )?;
    check(
        j["parent_pid"]
            .as_u64()
            .is_some_and(|n| n > 0 && n <= u32::MAX as u64),
        "更新任务原进程无效。",
    )?;
    Ok(j)
}
fn directory(p: &Path) -> R {
    let m = p.symlink_metadata()?;
    check(
        m.is_dir() && m.file_attributes() & 0x400 == 0,
        "更新目录不能是符号链接或重解析点。",
    )
}
fn original(j: &V) -> R {
    let t = path(j, "target")?;
    check(
        regular(t)? == j["old_identity"] && hash(t)? == j["old_sha256"],
        "原 EXE 已被外部更改，拒绝覆盖。",
    )
}
fn install(i: &V) -> R<V> {
    let t = env::current_exe()?;
    let src = path(i, "downloaded")?;
    let h = s(i, "sha256")?.to_ascii_lowercase();
    check(hex(&h, 64), "新版本 SHA-256 校验值无效。")?;
    let identity = regular(&t)?;
    check(
        exe(&t) && exe(src) && identity != regular(src)?,
        "必须使用独立下载的新 EXE 更新当前 EXE。",
    )?;
    check(hash(src)? == h, "下载文件 SHA-256 不匹配，未启动安装。")?;
    let data = path(i, "data_dir")?;
    let updates = data.join("updates");
    fs::create_dir_all(&updates)?;
    directory(&updates)?;
    let mut bytes = [0u8; 16];
    check(
        unsafe { BCryptGenRandom(0, bytes.as_mut_ptr(), 16, 2) } == 0,
        "无法生成更新标识。",
    )?;
    let id = format!("{:032x}", u128::from_le_bytes(bytes));
    let dir = updates.join(&id);
    let stage = sibling(&t, &id, "update")?;
    let backup = dir.join("previous.exe");
    fs::create_dir(&dir)?;
    let mut j = json!({"schema":1,"id":id,"data_dir":data,"job_dir":dir,"target":t,"downloaded":src,"staged":stage,"backup":backup,"sha256":h,"old_identity":identity,"parent_pid":process::id()});
    let mut staged = false;
    let result = (|| -> R<V> {
        copy(src, &stage)?;
        staged = true;
        verified(&stage, &j["sha256"])?;
        copy(&t, &backup)?;
        j["old_sha256"] = hash(&backup)?;
        original(&j)?;
        write(&dir.join("job.json"), &j)?;
        let mut helper = launch(&j, Some("--apply-update"))?;
        let ready = handshake(&j, "ready.json", 25, "等待独立更新助手", Some(&mut helper))?;
        let _proc = Process::live(&ready["pid"], src)?;
        marker(&j, "commit.json", json!({}))?;
        handshake(
            &j,
            "accepted.json",
            10,
            "等待更新助手接受任务",
            Some(&mut helper),
        )?;
        Ok(json!(true))
    })();
    if let Err(e) = &result {
        let _ = marker(&j, "cancel.json", json!({"error":e.to_string()}));
        let _ = marker(
            &j,
            "result.json",
            json!({"error":e.to_string(),"ok":false,"status":"failed","target":t}),
        );
        if staged && verified(&stage, &j["sha256"]).is_ok() {
            let _ = fs::remove_file(stage);
        }
    }
    result
}
fn replace(j: &V, src: &Path, rollback: bool) -> R {
    let start = Instant::now();
    let t = path(j, "target")?;
    loop {
        cancelled(j)?;
        verified(src, &j[if rollback { "old_sha256" } else { "sha256" }])?;
        if rollback {
            verified(t, &j["sha256"])?
        } else {
            original(j)?
        }
        match fs::rename(src, t) {
            Ok(()) => return Ok(()),
            Err(e) if matches!(e.raw_os_error(), Some(5 | 32 | 33)) => {
                check(
                    start.elapsed() < Duration::from_secs(30),
                    "原程序或启动器仍占用 EXE，未完成文件替换。",
                )?;
                sleep(Duration::from_millis(200))
            }
            Err(e) => return Err(e.into()),
        }
    }
}
fn completed() -> String {
    let mut time = [0u16; 8];
    unsafe { GetSystemTime(&mut time) };
    let [y, m, _, d, h, min, sec, _] = time;
    format!("{y:04}-{m:02}-{d:02}T{h:02}:{min:02}:{sec:02}+00:00")
}
fn apply(j: &V) -> R<V> {
    let t = path(j, "target")?;
    let backup = path(j, "backup")?;
    let staged = path(j, "staged")?;
    let mut exited = false;
    let mut replaced = false;
    let mut child = None;
    let result = (|| -> R {
        let downloaded = path(j, "downloaded")?;
        check(
            env::current_exe()?.canonicalize()? == downloaded.canonicalize()?,
            "更新助手不是本次下载的 EXE。",
        )?;
        let parent = Process::live(&j["parent_pid"], t)?;
        verified(downloaded, &j["sha256"])?;
        verified(staged, &j["sha256"])?;
        verified(backup, &j["old_sha256"])?;
        original(j)?;
        marker(j, "ready.json", json!({"pid":process::id()}))?;
        handshake(j, "commit.json", 25, "等待原程序确认", None)?;
        marker(j, "accepted.json", json!({"pid":process::id()}))?;
        wait(j, 60, "等待原程序退出", || {
            Ok(parent.exited()?.then_some(V::Bool(true)))
        })?;
        exited = true;
        drop(parent);
        replace(j, staged, false)?;
        replaced = true;
        verified(t, &j["sha256"])?;
        let launched = child.insert(launch(j, Some("--update-complete"))?);
        let ready = handshake(
            j,
            "new-ready.json",
            30,
            "验证新版本界面启动",
            Some(launched),
        )?;
        Process::live(&ready["pid"], t)?;
        check(launched.try_wait()?.is_none(), "新版本启动后已退出。")
    })();
    if let Err(e) = result {
        let mut error = e.to_string();
        let mut status = "failed";
        let mut restarted = false;
        if exited {
            let recovery = (|| -> R {
                if replaced {
                    if let Some(c) = child.as_mut() {
                        stop(c)?
                    }
                    verified(t, &j["sha256"])?;
                    verified(backup, &j["old_sha256"])?;
                    let rollback = sibling(t, s(j, "id")?, "rollback")?;
                    copy(backup, &rollback)?;
                    replace(j, &rollback, true)?;
                    verified(t, &j["old_sha256"])?;
                    status = "rolled_back";
                } else {
                    original(j)?
                }
                drop(launch(j, None)?);
                restarted = true;
                Ok(())
            })();
            if let Err(e) = recovery {
                error.push_str(&format!("\n恢复旧版：{e}"))
            }
        }
        let _ = marker(
            j,
            "result.json",
            json!({"ok":false,"status":status,"error":error,"target":t,"backup":backup,"old_restart_requested":restarted}),
        );
        return Ok(json!(1));
    }
    let _ = marker(
        j,
        "result.json",
        json!({"ok":true,"status":"success","target":t,"backup":backup,"completed":completed()}),
    );
    Ok(json!(0))
}
fn execute(i: &V) -> R<V> {
    let op = s(i, "op")?;
    if op == "install" {
        return install(i);
    }
    let j = load(path(i, "jobfile")?)?;
    if op == "apply" {
        return apply(&j);
    }
    let t = path(&j, "target")?;
    check(
        env::current_exe()?.canonicalize()? == t.canonicalize()?,
        "更新完成参数与当前 EXE 不匹配。",
    )?;
    match op {
        "data" => Ok(j["data_dir"].clone()),
        "ready" => {
            verified(t, &j["sha256"])?;
            marker(&j, "new-ready.json", json!({"pid":process::id()}))?;
            Ok(json!(true))
        }
        _ => Err("未知更新操作。".into()),
    }
}
pub fn run(input: &V) -> V {
    match execute(input) {
        Ok(data) => json!({"data":data}),
        Err(e) => json!({"error":e.to_string()}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_install_rejects_bad_hash_before_writing() -> R {
        let t = env::current_exe()?;
        let d = env::temp_dir().join(format!("installer-bad-{}", process::id()));
        fs::create_dir(&d)?;
        let src = d.join("download.exe");
        fs::write(&src, b"MZ new")?;
        let e =
            install(&json!({"downloaded":src,"sha256":"0".repeat(64),"data_dir":d})).unwrap_err();
        assert!(e.to_string().contains("SHA-256"), "{e}");
        assert!(!d.join("updates").exists());
        assert!(!Process::live(&json!(process::id()), &t)?.exited()?);
        fs::remove_dir_all(d)?;
        Ok(())
    }
    #[test]
    fn native_handshake_replace_and_rollback() -> R {
        let data = env::temp_dir().join(format!("installer-job-{}", process::id()));
        let id = "a".repeat(32);
        let dir = data.join("updates").join(&id);
        fs::create_dir(&data)?;
        fs::create_dir_all(&dir)?;
        let target = data.join("旧 程序.exe");
        let downloaded = data.join("新程序.exe");
        let stage = sibling(&target, &id, "update")?;
        let backup = dir.join("previous.exe");
        fs::write(&target, b"MZ old")?;
        fs::write(&downloaded, b"MZ new")?;
        copy(&target, &backup)?;
        copy(&downloaded, &stage)?;
        let job = dir.join("job.json");
        write(
            &job,
            &json!({"schema":1,"id":id,"data_dir":data,"job_dir":dir,"target":target,"downloaded":downloaded,"staged":stage,"backup":backup,"sha256":hash(&downloaded)?,"old_sha256":hash(&backup)?,"old_identity":regular(&target)?,"parent_pid":process::id()}),
        )?;
        let j = load(&job)?;
        marker(&j, "ready.json", json!({"pid":process::id()}))?;
        assert_eq!(
            handshake(&j, "ready.json", 0, "ready", None)?["pid"],
            process::id()
        );
        fs::write(&stage, b"tamper")?;
        assert!(replace(&j, &stage, false).is_err());
        assert_eq!(fs::read(&target)?, b"MZ old");
        fs::write(&stage, b"MZ new")?;
        replace(&j, &stage, false)?;
        let rollback = sibling(&target, &id, "rollback")?;
        copy(&backup, &rollback)?;
        fs::write(&target, b"external")?;
        assert!(replace(&j, &rollback, true).is_err());
        fs::write(&target, b"MZ new")?;
        replace(&j, &rollback, true)?;
        assert_eq!(fs::read(&target)?, b"MZ old");
        assert_eq!(fs::read(&backup)?, b"MZ old");
        fs::remove_dir_all(data)?;
        Ok(())
    }
}
