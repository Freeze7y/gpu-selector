use serde_json::{json, Value};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
};

#[link(name = "cfgmgr32")]
extern "system" {
    fn CM_Get_Device_ID_List_SizeW(n: *mut u32, filter: *const u16, flags: u32) -> u32;
    fn CM_Get_Device_ID_ListW(filter: *const u16, buf: *mut u16, n: u32, flags: u32) -> u32;
    fn CM_Locate_DevNodeW(node: *mut u32, id: *mut u16, flags: u32) -> u32;
    fn CM_Get_DevNode_Status(flags: *mut u32, problem: *mut u32, node: u32, opts: u32) -> u32;
}
fn pci() -> Result<Value, String> {
    let filter = [80u16, 67, 73, 0];
    for _ in 0..3 {
        let mut n = 0;
        let rc = unsafe { CM_Get_Device_ID_List_SizeW(&mut n, filter.as_ptr(), 257) };
        if rc != 0 {
            return Err(format!(
                "无法读取当前 PCI 设备列表大小：CONFIGRET=0x{rc:08X}"
            ));
        }
        let mut buf = vec![0; n as usize];
        let rc = unsafe { CM_Get_Device_ID_ListW(filter.as_ptr(), buf.as_mut_ptr(), n, 257) };
        if rc == 26 {
            continue;
        }
        if rc != 0 {
            return Err(format!("无法读取当前 PCI 设备列表：CONFIGRET=0x{rc:08X}"));
        }
        return Ok(json!(buf
            .split(|&c| c == 0)
            .filter(|s| !s.is_empty())
            .map(|s| String::from_utf16_lossy(s).to_uppercase())
            .collect::<Vec<_>>()));
    }
    Err("PCI 设备列表在读取期间持续变化，请刷新后重试。".into())
}
fn status(id: &str) -> Result<Value, String> {
    let mut buf: Vec<_> = id.encode_utf16().chain([0]).collect();
    let (mut node, mut flags, mut code) = (0, 0, 0);
    let rc = unsafe { CM_Locate_DevNodeW(&mut node, buf.as_mut_ptr(), 0) };
    if rc != 0 {
        return Err(format!("无法定位当前设备：CONFIGRET=0x{rc:08X}"));
    }
    let rc = unsafe { CM_Get_DevNode_Status(&mut flags, &mut code, node, 0) };
    if rc != 0 {
        return Err(format!("无法读取设备状态：CONFIGRET=0x{rc:08X}"));
    }
    if flags & 1024 == 0 {
        code = 0
    }
    Ok(json!({"flags":flags,"problem":code,"disabled":code==22,"started":flags&8!=0}))
}
fn tail(path: &Path, limit: usize) -> std::io::Result<Value> {
    let mut f = File::open(path)?;
    let size = f.metadata()?.len();
    // Read backwards only until the requested number of records is covered.
    let floor = size.saturating_sub(2097152);
    let mut pos = size;
    let mut count = 0;
    let mut blocks = Vec::new();
    while pos > floor && count <= limit {
        let start = pos.saturating_sub(65536).max(floor);
        let mut block = vec![0; (pos - start) as usize];
        f.seek(SeekFrom::Start(start))?;
        f.read_exact(&mut block)?;
        count += block.iter().filter(|&&b| b == 10).count();
        blocks.push(block);
        pos = start;
    }
    let buf: Vec<u8> = blocks.into_iter().rev().flatten().collect();
    let mut bytes = &buf[..];
    if pos > 0 {
        f.seek(SeekFrom::Start(pos - 1))?;
        let mut prev = [0];
        f.read_exact(&mut prev)?;
        if prev[0] != 10 {
            bytes = bytes.splitn(2, |&c| c == 10).nth(1).unwrap_or_default();
        }
    }
    if bytes.is_empty() {
        return Ok(json!([]));
    }
    if let Some(b) = bytes.strip_suffix(b"\n") {
        bytes = b
    }
    let mut rows:Vec<_>=bytes.rsplit(|&c|c==10).take(limit).map(|line|{
 match serde_json::from_slice::<Value>(line){
 Ok(row) if ["time","action","result","details"].iter().all(|k|row[*k].is_string())=>row,
 _=>json!({"time":"","action":"日志读取","result":"损坏记录","details":"日志字段或编码无效"})
 }
 }).collect();
    rows.reverse();
    Ok(Value::Array(rows))
}
fn profile(path: &Path) -> Result<Value, String> {
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|f| f.take(1048577).read_to_end(&mut bytes))
        .map_err(|e| e.to_string())?;
    if bytes.len() > 1048576 {
        return Err("方案文件过大。".into());
    }
    let v: Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    if v["schema"] != 1 {
        return Err("不支持的方案格式。".into());
    }
    if v["name"].as_str().unwrap_or("").trim().is_empty() {
        return Err("方案名称无效。".into());
    }
    if !v["created"].is_string() {
        return Err("方案时间无效。".into());
    }
    if !v["apps"].as_array().is_some_and(|a| a.len() <= 450) {
        return Err("方案应用列表无效或超过 450 项。".into());
    }
    Ok(v)
}
pub fn run(input: &Value) -> Value {
    let path = Path::new(input["path"].as_str().unwrap_or(""));
    let result = match input["op"].as_str().unwrap_or("") {
        "hash" => crate::files::digest(path),
        "encode" => crate::files::encode(input["script"].as_str().unwrap()),
        "pci" => pci(),
        "status" => status(input["id"].as_str().unwrap_or("")),
        "logs" => {
            tail(path, input["limit"].as_u64().unwrap_or(500) as usize).map_err(|e| e.to_string())
        }
        "profile" => profile(path),
        "apps" => {
            let rows = input["rows"].as_array().unwrap();
            let parse = |chunk: &[Value]| {
                chunk
                    .iter()
                    .map(|row| {
                        let mode = crate::prefs::run(&json!({"action":"parse","raw":row[1]}));
                        Value::Array(vec![
                            mode,
                            Value::Bool(Path::new(row[0].as_str().unwrap()).is_file()),
                        ])
                    })
                    .collect::<Vec<_>>()
            };
            let output = if rows.len() < 96 {
                parse(rows)
            } else {
                std::thread::scope(|scope| {
                    let jobs: Vec<_> = rows
                        .chunks(rows.len().div_ceil(4))
                        .map(|chunk| scope.spawn(move || parse(chunk)))
                        .collect();
                    jobs.into_iter()
                        .flat_map(|job| job.join().unwrap())
                        .collect()
                })
            };
            Ok(Value::Array(output))
        }
        _ => Err("未知操作".into()),
    };
    match result {
        Ok(v) => json!({"data":v}),
        Err(e) => json!({"error":e}),
    }
}
