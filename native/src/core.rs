//! Registry backend for select_default_GPU (AGPL-3.0).
use serde_json::{json, Value as V};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom, Write},
    path::PathBuf,
    ptr::{null, null_mut},
};

const CLASS: &str =
    r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}";
const PCI: &str = r"SYSTEM\CurrentControlSet\Enum\PCI";
const PREF: &str = r"Software\Microsoft\DirectX\UserGpuPreferences";
const SETTINGS: &str = r"Software\Microsoft\DirectX\GraphicsSettings";
const GLOBAL: &str = "DirectXUserGlobalSettings";
const GL: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\OpenGLDrivers\MSOGL";
const OPTIONS: [&str; 2] = [
    "DefaultHighPerfGPUApplicable",
    "SpecificGPUOptionApplicable",
];
const LIMIT: usize = 1024 * 1024;

enum Error {
    Invalid(String),
    Io(io::Error),
}
impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(s) => s.fmt(f),
            Self::Io(e) => e.fmt(f),
        }
    }
}
type R<T> = Result<T, Error>;
fn invalid<T>(s: impl Into<String>) -> R<T> {
    Err(Error::Invalid(s.into()))
}
fn s(v: &V) -> &str {
    v.as_str().unwrap_or("")
}
fn wide(v: &str) -> R<Vec<u16>> {
    if v.contains('\0') {
        return invalid("字符串包含空字符。");
    }
    Ok(v.encode_utf16().chain([0]).collect())
}
fn status(rc: i32) -> R<()> {
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(rc).into())
    }
}

#[link(name = "advapi32")]
extern "system" {
    fn RegOpenKeyExW(h: isize, path: *const u16, opt: u32, access: u32, out: *mut isize) -> i32;
    fn RegCreateKeyExW(
        h: isize,
        path: *const u16,
        res: u32,
        class: *mut u16,
        opt: u32,
        access: u32,
        sa: *const u8,
        out: *mut isize,
        disp: *mut u32,
    ) -> i32;
    fn RegCloseKey(h: isize) -> i32;
    fn RegQueryValueExW(
        h: isize,
        name: *const u16,
        res: *mut u32,
        kind: *mut u32,
        data: *mut u8,
        len: *mut u32,
    ) -> i32;
    fn RegSetValueExW(
        h: isize,
        name: *const u16,
        res: u32,
        kind: u32,
        data: *const u8,
        len: u32,
    ) -> i32;
    fn RegDeleteValueW(h: isize, name: *const u16) -> i32;
    fn RegEnumKeyExW(
        h: isize,
        i: u32,
        name: *mut u16,
        n: *mut u32,
        res: *mut u32,
        class: *mut u16,
        size: *mut u32,
        time: *mut u64,
    ) -> i32;
    fn RegEnumValueW(
        h: isize,
        i: u32,
        name: *mut u16,
        n: *mut u32,
        res: *mut u32,
        kind: *mut u32,
        data: *mut u8,
        size: *mut u32,
    ) -> i32;
    fn OpenProcessToken(process: isize, access: u32, token: *mut isize) -> i32;
    fn GetTokenInformation(
        token: isize,
        class: u32,
        data: *mut u8,
        len: u32,
        size: *mut u32,
    ) -> i32;
    fn ConvertSidToStringSidW(sid: *const u8, out: *mut *mut u16) -> i32;
}
#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentProcess() -> isize;
    fn CloseHandle(h: isize) -> i32;
    fn LocalFree(h: *mut u16) -> *mut u16;
}
fn user() -> R<String> {
    unsafe {
        let mut token = 0;
        if OpenProcessToken(GetCurrentProcess(), 8, &mut token) == 0 {
            return Err(io::Error::last_os_error().into());
        }
        // TOKEN_USER starts with the SID pointer. Use pointer-aligned storage.
        let mut buf = [0usize; 128];
        let mut len = 0;
        let ok = GetTokenInformation(
            token,
            1,
            buf.as_mut_ptr().cast(),
            std::mem::size_of_val(&buf) as u32,
            &mut len,
        );
        let err = io::Error::last_os_error();
        CloseHandle(token);
        if ok == 0 {
            return Err(err.into());
        }
        let mut p = null_mut();
        if ConvertSidToStringSidW(buf[0] as *const u8, &mut p) == 0 {
            return Err(io::Error::last_os_error().into());
        }
        let mut n = 0;
        while *p.add(n) != 0 {
            n += 1
        }
        let text = String::from_utf16_lossy(std::slice::from_raw_parts(p, n));
        LocalFree(p);
        Ok(text)
    }
}

struct Key(isize);
impl Drop for Key {
    fn drop(&mut self) {
        unsafe {
            RegCloseKey(self.0);
        }
    }
}
impl Key {
    fn open(root: &str, path: &str, view: u64, write: bool, create: bool) -> R<Option<Self>> {
        let root = match root {
            "HKLM" => -2147483646,
            "HKCU" => -2147483647,
            _ => return invalid("注册表根键无效。"),
        };
        let access = if write { 2 } else { 0x20019 }
            | match view {
                64 => 0x100,
                32 => 0x200,
                _ => return invalid("注册表视图无效。"),
            };
        let path = wide(path)?;
        let mut h = 0;
        let rc = unsafe {
            if create {
                RegCreateKeyExW(
                    root,
                    path.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    access,
                    null(),
                    &mut h,
                    null_mut(),
                )
            } else {
                RegOpenKeyExW(root, path.as_ptr(), 0, access, &mut h)
            }
        };
        if !create && matches!(rc, 2 | 3) {
            return Ok(None);
        }
        status(rc)?;
        Ok(Some(Self(h)))
    }
    fn read(&self, name: &str) -> R<V> {
        let name = wide(name)?;
        let mut kind = 0;
        let mut data = vec![0u8; 512];
        loop {
            let mut len = data.len() as u32;
            let rc = unsafe {
                RegQueryValueExW(
                    self.0,
                    name.as_ptr(),
                    null_mut(),
                    &mut kind,
                    data.as_mut_ptr(),
                    &mut len,
                )
            };
            if rc == 2 {
                return Ok(V::Null);
            }
            if rc == 234 && len as usize > data.len() {
                data.resize(len as usize, 0);
                continue;
            }
            status(rc)?;
            data.truncate(len as usize);
            break;
        }
        let raw = match kind {
            1 | 2 | 7 => {
                if data.len() % 2 != 0 {
                    return invalid("注册表字符串长度无效。");
                }
                let units = data
                    .chunks_exact(2)
                    .map(|p| u16::from_le_bytes([p[0], p[1]]))
                    .collect::<Vec<_>>();
                let text = String::from_utf16(&units)
                    .map_err(|_| Error::Invalid("注册表字符串编码无效。".into()))?;
                let text = text.trim_end_matches('\0');
                if kind == 7 {
                    json!(text.split_terminator('\0').collect::<Vec<_>>())
                } else {
                    json!(text)
                }
            }
            4 if data.len() == 4 => json!(u32::from_le_bytes(data.try_into().unwrap())),
            11 if data.len() == 8 => json!(u64::from_le_bytes(data.try_into().unwrap())),
            _ => json!({"binary":data}),
        };
        Ok(json!([raw, kind]))
    }
    fn names(&self, values: bool) -> R<Vec<String>> {
        let mut result = Vec::new();
        let mut name = vec![0u16; if values { 16384 } else { 256 }];
        for i in 0..u32::MAX {
            let mut len = name.len() as u32;
            let rc = unsafe {
                if values {
                    RegEnumValueW(
                        self.0,
                        i,
                        name.as_mut_ptr(),
                        &mut len,
                        null_mut(),
                        null_mut(),
                        null_mut(),
                        null_mut(),
                    )
                } else {
                    RegEnumKeyExW(
                        self.0,
                        i,
                        name.as_mut_ptr(),
                        &mut len,
                        null_mut(),
                        null_mut(),
                        null_mut(),
                        null_mut(),
                    )
                }
            };
            if rc == 259 {
                break;
            }
            status(rc)?;
            result.push(
                String::from_utf16(&name[..len as usize])
                    .map_err(|_| Error::Invalid("注册表名称编码无效。".into()))?,
            );
        }
        Ok(result)
    }
}
fn children(root: &str, path: &str) -> R<Vec<String>> {
    match Key::open(root, path, 64, false, false)? {
        Some(key) => key.names(false),
        None => Ok(vec![]),
    }
}
fn read(root: &str, path: &str, name: &str, view: u64) -> R<V> {
    match Key::open(root, path, view, false, false)? {
        Some(key) => key.read(name),
        None => Ok(V::Null),
    }
}
fn machine(path: &str, name: &str) -> R<V> {
    Ok(read("HKLM", path, name, 64)?[0].clone())
}
fn read_op(op: &V) -> R<V> {
    read(
        s(&op["root"]),
        s(&op["path"]),
        s(&op["name"]),
        op["view"].as_u64().unwrap_or(64),
    )
}
fn encode(v: &V) -> R<(u32, Vec<u8>)> {
    let raw = &v[0];
    let kind = v[1].as_u64();
    let mut words = Vec::new();
    match kind {
        Some(1 | 2) if raw.is_string() => words = wide(s(raw))?,
        Some(4) if raw.as_u64().is_some_and(|x| x <= u32::MAX as u64) => {
            return Ok((4, (raw.as_u64().unwrap() as u32).to_le_bytes().to_vec()))
        }
        Some(7) if raw.as_array().is_some_and(|a| a.iter().all(V::is_string)) => {
            for x in raw.as_array().unwrap() {
                words.extend(wide(s(x))?)
            }
            words.push(0);
        }
        _ => return invalid("不支持的注册表值类型。"),
    }
    Ok((
        kind.unwrap() as u32,
        words.into_iter().flat_map(u16::to_le_bytes).collect(),
    ))
}
fn write_op(op: &V) -> R<()> {
    let value = &op["value"];
    let name = wide(s(&op["name"]))?;
    let Some(key) = Key::open(
        s(&op["root"]),
        s(&op["path"]),
        op["view"].as_u64().unwrap_or(0),
        true,
        !value.is_null(),
    )?
    else {
        return Ok(());
    };
    if value.is_null() {
        let rc = unsafe { RegDeleteValueW(key.0, name.as_ptr()) };
        if rc == 2 {
            return Ok(());
        }
        return status(rc);
    }
    let (kind, data) = encode(value)?;
    status(unsafe {
        RegSetValueExW(
            key.0,
            name.as_ptr(),
            0,
            kind,
            data.as_ptr(),
            data.len() as u32,
        )
    })
}

fn number(key: &str) -> bool {
    key.len() == 4 && key.bytes().all(|c| c.is_ascii_digit())
}
fn app(name: &str) -> bool {
    let path = name.replace('/', "\\");
    let b = path.as_bytes();
    let absolute = b.len() >= 3
        && b[0].is_ascii_alphabetic()
        && &b[1..3] == b":\\"
        && !path[2..].contains(':');
    let unc = path.starts_with("\\\\")
        && !path.contains(':')
        && path[2..]
            .split('\\')
            .take(3)
            .filter(|x| !x.is_empty())
            .count()
            == 3;
    (absolute || unc)
        && path.to_ascii_lowercase().ends_with(".exe")
        && !path.contains(['\0', '\n', '\r'])
}
fn validate(plan: &V) -> R<&[V]> {
    let Some(ops) = plan.as_array().filter(|v| (1..=512).contains(&v.len())) else {
        return invalid("操作列表无效或超过 512 项。");
    };
    let mut seen = HashSet::new();
    for op in ops {
        if !op.as_object().is_some_and(|m| {
            m.len() == 5
                && ["root", "path", "name", "view", "value"]
                    .iter()
                    .all(|k| m.contains_key(*k))
        }) {
            return invalid("操作字段无效。");
        }
        let (Some(root), Some(path), Some(name), Some(view)) = (
            op["root"].as_str(),
            op["path"].as_str(),
            op["name"].as_str(),
            op["view"].as_u64(),
        ) else {
            return invalid("注册表位置格式无效。");
        };
        let valid = match (root, path, view) {
            ("HKCU", PREF, 64) => name == GLOBAL || app(name),
            ("HKCU", SETTINGS, 64) => OPTIONS.contains(&name),
            ("HKLM", GL, 32 | 64) => matches!(name, "DLL" | "DriverVersion" | "Version" | "Flags"),
            ("HKLM", _, 64) => {
                path.strip_prefix(CLASS)
                    .and_then(|p| p.strip_prefix('\\'))
                    .is_some_and(number)
                    && matches!(
                        name,
                        "OpenGLDriverName"
                            | "_OpenGLDriverName"
                            | "OpenGLDriverNameWow"
                            | "_OpenGLDriverNameWow"
                    )
            }
            _ => false,
        };
        if !valid {
            return invalid("包含本工具范围以外的注册表项，拒绝操作。");
        }
        if !seen.insert((root, path, name.to_lowercase(), view)) {
            return invalid("操作列表包含重复项目。");
        }
        let v = &op["value"];
        if !v.is_null() {
            if !v.as_array().is_some_and(|a| a.len() == 2) {
                return invalid("注册表值格式无效。");
            }
            encode(v)?;
        }
    }
    Ok(ops)
}
fn identity(plan: &[V]) -> R<V> {
    let mut paths = BTreeSet::new();
    for op in plan.iter().filter(|op| op["root"] == "HKLM") {
        let path = s(&op["path"]);
        if path.starts_with(CLASS) {
            paths.insert(path.to_owned());
        }
        if path == GL {
            for key in children("HKLM", CLASS)?.iter().filter(|n| number(n)) {
                paths.insert(format!("{CLASS}\\{key}"));
            }
        }
    }
    let mut drivers = json!({});
    for p in paths {
        let mut fields = Vec::new();
        for n in [
            "DriverDesc",
            "DriverVersion",
            "DriverDate",
            "MatchingDeviceId",
        ] {
            fields.push(machine(&p, n)?)
        }
        drivers[&p] = V::Array(fields);
    }
    Ok(
        json!({"user":user()?,"machine":machine(r"SOFTWARE\Microsoft\Cryptography","MachineGuid")?,"drivers":drivers}),
    )
}
fn check(plan: &[V]) -> R<Vec<String>> {
    let mut errors = vec![];
    for op in plan {
        let actual = read_op(op)?;
        if actual != op["value"] {
            errors.push(format!(
                "{}\\{} [{}] {}\n  期望：{}\n  实际：{}",
                s(&op["root"]),
                s(&op["path"]),
                op["view"],
                s(&op["name"]),
                op["value"],
                actual
            ))
        }
    }
    Ok(errors)
}
fn restore(saved: &V, live: bool) -> R<V> {
    if !saved.is_object() {
        return invalid("备份内容不是对象");
    }
    if saved["schema"] != 2 {
        return invalid("此备份缺少新版身份和驱动信息，不能自动恢复；原文件可供人工检查。");
    }
    let before = &saved["before"];
    let after = &saved["after"];
    if !before.as_array().is_some_and(|a| {
        (1..=512).contains(&a.len()) && after.as_array().is_some_and(|b| a.len() == b.len())
    }) {
        return invalid("备份操作列表无效。");
    }
    let old = validate(before)?;
    let new = validate(after)?;
    for (a, b) in old.iter().zip(new) {
        if ["root", "path", "name", "view"]
            .iter()
            .any(|k| a[*k] != b[*k])
        {
            return invalid("备份前后项目不匹配。");
        }
    }
    if live {
        if saved["identity"] != identity(old)? {
            return invalid("备份不属于当前用户/电脑，或相关显卡驱动已更新，不能自动恢复。");
        }
        if !check(new)?.is_empty() {
            return invalid(
                "设置在备份后已发生变化，拒绝覆盖后续修改。请从最新且匹配的备份开始恢复。",
            );
        }
    }
    Ok(before.clone())
}
fn transact(
    plan: &[V],
    before: &[V],
    backup: &str,
    mut write: impl FnMut(&V) -> R<()>,
    verify: impl Fn(&[V]) -> R<Vec<String>>,
) -> R<()> {
    let mut count = 0;
    let result = (|| {
        for op in plan {
            count += 1;
            write(op)?
        }
        let errors = verify(plan)?;
        if !errors.is_empty() {
            return invalid(format!("写入后的读回校验失败：{}", errors.join("\n")));
        }
        Ok(())
    })();
    if let Err(e) = result {
        let mut errors = Vec::new();
        let applied = &before[..count];
        for op in applied.iter().rev() {
            if let Err(e) = write(op) {
                errors.push(e.to_string())
            }
        }
        match verify(applied) {
            Ok(v) => errors.extend(v),
            Err(e) => errors.push(e.to_string()),
        }
        let msg = if errors.is_empty() {
            "已回滚本次修改的注册表值。".to_string()
        } else {
            format!("回滚失败：{}", errors.join("; "))
        };
        return Err(io::Error::other(format!("{e}\n备份：{backup}\n{msg}")).into());
    }
    Ok(())
}
fn apply(i: &V) -> R<V> {
    let plan = validate(&i["plan"])?;
    let mut before = i["plan"].clone();
    for op in before.as_array_mut().unwrap() {
        op["value"] = read_op(op)?
    }
    // Reject unsupported originals before creating an unrecoverable backup.
    let old = validate(&before)?;
    let payload =
        json!({"schema":2,"label":i["label"],"identity":identity(plan)?,"before":old,"after":plan});
    let bytes = serde_json::to_vec_pretty(&payload).map_err(io::Error::other)?;
    if bytes.len() > LIMIT {
        return invalid("备份超过 1 MB 恢复上限，请分批操作。");
    }
    let folder = PathBuf::from(s(&i["folder"]));
    fs::create_dir_all(&folder)?;
    let label: String = s(&i["label"])
        .chars()
        .take(80)
        .map(|c| {
            if c < ' ' || "<>:\"/\\|?*".contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    let stamp = s(&i["stamp"]);
    if stamp.is_empty() || !stamp.bytes().all(|x| x.is_ascii_digit() || x == b'-') {
        return invalid("备份时间无效。");
    }
    let path = folder.join(format!("{stamp}-{label}.json"));
    let mut file = File::create_new(&path)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    drop(file);
    transact(plan, old, &path.to_string_lossy(), write_op, check)?;
    Ok(json!(path))
}
fn op(root: &str, path: &str, name: &str, view: u64, value: V) -> V {
    json!({"root":root,"path":path,"name":name,"view":view,"value":value})
}
fn gl(i: &V) -> R<V> {
    let gpu = &i["gpu"];
    if gpu["present"] == false {
        return invalid("此显卡当前未连接，不能设为 OpenGL 目标。");
    }
    if s(&gpu["gl"]).is_empty() || s(&gpu["gl32"]).is_empty() {
        return invalid("此设备缺少 64 位或 32 位 OpenGL ICD，无法完整执行原程序的切换。");
    }
    let mut plan = Vec::new();
    for (view, field) in [(64, "gl"), (32, "gl32")] {
        plan.push(op("HKLM", GL, "DLL", view, json!([gpu[field], 1])));
        for (name, data) in [("DriverVersion", 1), ("Version", 2), ("Flags", 3)] {
            plan.push(op("HKLM", GL, name, view, json!([data, 4])))
        }
    }
    for g in array(&i["gpus"])? {
        if g["present"] == false || (s(&g["gl"]).is_empty() && s(&g["gl32"]).is_empty()) {
            continue;
        }
        let path = format!("{CLASS}\\{}", s(&g["key"]));
        for (name, field) in [("OpenGLDriverName", "gl"), ("OpenGLDriverNameWow", "gl32")] {
            if !s(&g[field]).is_empty() {
                plan.push(op(
                    "HKLM",
                    &path,
                    &format!("_{name}"),
                    64,
                    json!([g[field], 1]),
                ))
            }
            plan.push(op("HKLM", &path, name, 64, V::Null))
        }
    }
    Ok(V::Array(plan))
}
fn dx(i: &V) -> R<V> {
    let gpu = &i["gpu"];
    let reset = i["action"] == "reset";
    if !reset {
        if gpu["present"] == false {
            return invalid("此显卡当前未连接，不能设为 DirectX 目标。");
        }
        if s(&gpu["did"]).is_empty() {
            return invalid("此设备没有可用的 PCI 硬件 ID，不能设置 DirectX。");
        }
    }
    if !i["current"].is_null() && !i["current"].is_string() {
        return invalid("DirectX 全局设置的注册表类型异常，停止操作。");
    }
    let value = if reset {
        let fields = s(&i["current"])
            .split(';')
            .filter(|x| {
                !x.is_empty()
                    && !x
                        .split('=')
                        .next()
                        .unwrap_or("")
                        .trim()
                        .eq_ignore_ascii_case("highperfadapter")
            })
            .collect::<Vec<_>>();
        if fields.is_empty() {
            V::Null
        } else {
            json!([format!("{};", fields.join(";")), 1])
        }
    } else {
        json!([
            crate::dx(&json!({"current":i["current"],"did":gpu["did"]})),
            1
        ])
    };
    Ok(json!([op("HKCU", PREF, GLOBAL, 64, value)]))
}
fn preflight(i: &V) -> R<V> {
    for (bits, field, dir, arch) in [
        (64, "gl", "System32", 0x8664u16),
        (32, "gl32", "SysWOW64", 0x14cu16),
    ] {
        let raw = s(&i[field]);
        if raw.is_empty() {
            return invalid(format!("此设备缺少 {bits} 位 OpenGL ICD。"));
        }
        let mut path = PathBuf::from(raw);
        if !path.is_absolute() {
            path = PathBuf::from(s(&i["windir"])).join(dir).join(path)
        }
        let display = path.display();
        if !path.is_file() {
            return invalid(format!(
                "{bits} 位 OpenGL 驱动文件不存在：{display}\n请先修复或更新驱动。"
            ));
        }
        let mut f = File::open(&path)?;
        let mut header = [0u8; 6];
        if f.read_exact(&mut header[..2]).is_err() || &header[..2] != b"MZ" {
            return invalid(format!("不是有效的 Windows 驱动 DLL：{display}"));
        }
        f.seek(SeekFrom::Start(0x3c))?;
        let mut offset = [0u8; 4];
        if f.read_exact(&mut offset).is_err()
            || f.seek(SeekFrom::Start(u32::from_le_bytes(offset) as u64))
                .is_err()
            || f.read_exact(&mut header).is_err()
            || &header[..4] != b"PE\0\0"
            || header[4..] != arch.to_le_bytes()
        {
            return invalid(format!("{bits} 位驱动 DLL 架构不匹配：{display}"));
        }
    }
    Ok(json!(true))
}
fn array(v: &V) -> R<&[V]> {
    v.as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| Error::Invalid("列表格式无效。".into()))
}

fn pci_id(device: &str) -> Option<String> {
    let upper = device.to_ascii_uppercase();
    let id = upper.split_once("VEN_")?.1;
    let (vendor, id) = id.split_once("&DEV_")?;
    let (model, id) = id.split_once("&SUBSYS_")?;
    let sub = id.get(..8)?;
    if vendor.len() != 4
        || model.len() != 4
        || ![vendor, model, sub]
            .iter()
            .all(|x| x.bytes().all(|c| c.is_ascii_hexdigit()))
    {
        return None;
    }
    Some(format!("{vendor}&{model}&{sub}"))
}
fn driver(path: &str, name: &str) -> R<String> {
    for key in [name.to_string(), format!("_{name}")] {
        let raw = machine(path, &key)?;
        if let Some(a) = raw.as_array() {
            if !a.is_empty() {
                return Ok(a
                    .iter()
                    .map(s)
                    .find(|x| !x.is_empty())
                    .unwrap_or("")
                    .to_owned());
            }
        }
        if !s(&raw).is_empty() {
            return Ok(s(&raw).to_owned());
        }
    }
    Ok(String::new())
}
fn adapters(i: &V) -> R<V> {
    let present = array(&i["present"])?.iter().map(s).collect::<HashSet<_>>();
    let mut ids = HashMap::new();
    let mut live = HashSet::new();
    for device in children("HKLM", PCI)? {
        let Some(id) = pci_id(&device) else { continue };
        for instance in children("HKLM", &format!("{PCI}\\{device}"))? {
            let suffix = format!("{device}\\{instance}");
            let key = s(&machine(&format!("{PCI}\\{suffix}"), "Driver")?).to_lowercase();
            if key.is_empty() {
                continue;
            }
            if present.contains(format!("PCI\\{suffix}").to_uppercase().as_str()) {
                live.insert(key.clone());
                ids.insert(key, id.clone());
            } else {
                ids.entry(key).or_insert_with(|| id.clone());
            }
        }
    }
    let mut result = vec![];
    for key in children("HKLM", CLASS)?.iter().filter(|n| number(n)) {
        let path = format!("{CLASS}\\{key}");
        let name = machine(&path, "DriverDesc")?;
        if s(&name).is_empty() {
            continue;
        }
        let id = format!("{}\\{key}", CLASS.rsplit('\\').next().unwrap());
        result.push(json!({"name":name,"key":key,"did":ids.get(&id),"present":live.contains(&id),"gl":driver(&path,"OpenGLDriverName")?,"gl32":driver(&path,"OpenGLDriverNameWow")?}));
    }
    Ok(V::Array(result))
}
fn dispatch(i: &V) -> R<V> {
    let root = s(&i["root"]);
    let path = s(&i["path"]);
    match s(&i["action"]) {
        "application" => app_operation(i),
        "scheme" => scheme_plan(i),
        "read" => read_op(i),
        "write" => {
            validate(&json!([i["op"]]))?;
            write_op(&i["op"])?;
            Ok(json!(true))
        }
        "children" => Ok(json!(children(root, path)?)),
        "values" => {
            let mut out = vec![];
            if let Some(key) =
                Key::open(root, path, i["view"].as_u64().unwrap_or(64), false, false)?
            {
                for name in key.names(true)? {
                    let v = key.read(&name)?;
                    if !v.is_null() {
                        out.push(json!([name, v[0], v[1]]))
                    }
                }
            }
            Ok(V::Array(out))
        }
        "adapters" => adapters(i),
        "user" => Ok(json!(user()?)),
        "identity" => identity(array(&i["plan"])?),
        "settings" => Ok(json!(OPTIONS.map(|n| op(
            "HKCU",
            SETTINGS,
            n,
            64,
            json!([1, 4])
        )))),
        "gl" => gl(i),
        "dx" | "reset" => dx(i),
        "preflight" => preflight(i),
        "validate" => {
            validate(&i["plan"])?;
            Ok(json!(true))
        }
        "check" => Ok(json!(check(array(&i["plan"])?)?)),
        "apply" => apply(i),
        "backup" => restore(&i["saved"], i["live"] == true),
        "restore" => {
            let mut bytes = Vec::new();
            File::open(path)?
                .take(LIMIT as u64 + 1)
                .read_to_end(&mut bytes)?;
            if bytes.len() > LIMIT {
                return invalid("备份文件过大。");
            }
            let saved =
                serde_json::from_slice(&bytes).map_err(|e| Error::Invalid(e.to_string()))?;
            restore(&saved, true)
        }
        _ => invalid("未知注册表操作。"),
    }
}
pub fn run(i: &V) -> V {
    match dispatch(i) {
        Ok(v) => json!({"result":v}),
        Err(Error::Invalid(msg)) => json!({"error":msg}),
        Err(Error::Io(e)) => json!({"io":e.to_string(),"code":e.raw_os_error()}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rollback_includes_failing_item() {
        let mut writes = Vec::new();
        let result = transact(
            &[json!(1), json!(2), json!(3)],
            &[json!(4), json!(5), json!(6)],
            "test",
            |v| {
                writes.push(v.clone());
                if v == 2 {
                    invalid("failure")
                } else {
                    Ok(())
                }
            },
            |ops| {
                assert_eq!(ops, &[json!(4), json!(5)]);
                Ok(vec![])
            },
        );
        assert!(result.is_err());
        assert_eq!(writes, vec![json!(1), json!(2), json!(5), json!(4)]);
    }
    #[test]
    fn pci_match() {
        assert_eq!(
            pci_id("ven_10de&dev_abcd&subsys_12345678&rev_01").as_deref(),
            Some("10DE&ABCD&12345678")
        );
    }
}
fn app_operation(i: &V) -> R<V> {
    let path = s(&i["name"]);
    if !app(path) || path.contains('"') {
        return invalid("请选择完整路径的 .exe 文件。");
    }
    if i["exists"] == true && !PathBuf::from(path).is_file() {
        return invalid("应用文件不存在；请重新选择实际的 .exe 文件。");
    }
    let old = read("HKCU", PREF, path, 64)?;
    let clear = i["clear"] == true;
    if clear && old.is_null() {
        return invalid("该路径的设置记录已不存在，请刷新列表。");
    }
    if !old.is_null() && (old[1] != 1 || !old[0].is_string()) {
        return invalid(if clear {
            "应用设置不是字符串，停止清除。"
        } else {
            "应用设置不是字符串，停止修改。"
        });
    }
    let value = if clear {
        V::Null
    } else {
        let merged = crate::prefs::run(
            &json!({"action":"merge","raw":s(&old[0]),"preference":i["preference"]}),
        );
        if merged.is_null() {
            return invalid("不支持的应用 GPU 偏好。");
        }
        if merged["value"].is_null() {
            V::Null
        } else {
            json!([merged["value"], 1])
        }
    };
    Ok(op("HKCU", PREF, path, 64, value))
}
fn scheme_plan(i: &V) -> R<V> {
    let mut plan = Vec::new();
    if !i["dx"].is_null() {
        let action = if i["dx"] == "auto" { "reset" } else { "dx" };
        let current = read("HKCU", PREF, GLOBAL, 64)?;
        let ops = dx(&json!({"action":action,"current":current[0],"gpu":i["dx"]}))?;
        plan.extend_from_slice(array(&ops)?);
    }
    if !i["gl"].is_null() {
        preflight(&i["drivers"])?;
        let ops = gl(&json!({"gpu":i["gl"],"gpus":i["gpus"]}))?;
        plan.extend_from_slice(array(&ops)?);
    }
    for item in array(&i["apps"])? {
        plan.push(app_operation(&json!({"name":item["path"],"preference":item["preference"],"exists":item["preference"]!=0}))?);
    }
    let plan = V::Array(plan);
    validate(&plan)?;
    Ok(plan)
}
