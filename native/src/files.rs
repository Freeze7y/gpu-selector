use std::{fs::File, io::Read, path::Path, ptr::null_mut};
type Handle = *mut std::ffi::c_void;
#[link(name = "bcrypt")]
extern "system" {
    fn BCryptOpenAlgorithmProvider(
        out: *mut Handle,
        name: *const u16,
        provider: *const u16,
        flags: u32,
    ) -> i32;
    fn BCryptCreateHash(
        alg: Handle,
        out: *mut Handle,
        obj: *mut u8,
        n: u32,
        key: *mut u8,
        k: u32,
        flags: u32,
    ) -> i32;
    fn BCryptHashData(hash: Handle, data: *const u8, n: u32, flags: u32) -> i32;
    fn BCryptFinishHash(hash: Handle, data: *mut u8, n: u32, flags: u32) -> i32;
    fn BCryptDestroyHash(hash: Handle) -> i32;
    fn BCryptCloseAlgorithmProvider(alg: Handle, flags: u32) -> i32;
}
struct Algorithm(Handle);
struct Hash(Handle);
impl Drop for Algorithm {
    fn drop(&mut self) {
        unsafe {
            BCryptCloseAlgorithmProvider(self.0, 0);
        }
    }
}
impl Drop for Hash {
    fn drop(&mut self) {
        unsafe {
            BCryptDestroyHash(self.0);
        }
    }
}
fn check(status: i32) -> Result<(), String> {
    if status < 0 {
        Err(format!("Windows CNG: {status:08X}"))
    } else {
        Ok(())
    }
}
pub fn digest(path: &Path) -> Result<serde_json::Value, String> {
    let mut file = File::open(path).map_err(|e| e.to_string())?;
    let mut alg = null_mut();
    let mut hash = null_mut();
    let id: Vec<_> = "SHA256\0".encode_utf16().collect();
    unsafe {
        check(BCryptOpenAlgorithmProvider(
            &mut alg,
            id.as_ptr(),
            null_mut(),
            0,
        ))?;
        let alg = Algorithm(alg);
        check(BCryptCreateHash(
            alg.0,
            &mut hash,
            null_mut(),
            0,
            null_mut(),
            0,
            0,
        ))?;
        let hash = Hash(hash);
        let mut buf = vec![0; 262144];
        loop {
            let n = file.read(&mut buf).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            check(BCryptHashData(hash.0, buf.as_ptr(), n as u32, 0))?;
        }
        let mut out = [0; 32];
        check(BCryptFinishHash(hash.0, out.as_mut_ptr(), 32, 0))?;
        Ok(serde_json::Value::String(
            out.iter().map(|x| format!("{x:02x}")).collect(),
        ))
    }
}
#[link(name = "crypt32")]
extern "system" {
    fn CryptBinaryToStringA(
        data: *const u8,
        n: u32,
        flags: u32,
        out: *mut u8,
        size: *mut u32,
    ) -> i32;
}
pub fn encode(script: &str) -> Result<serde_json::Value, String> {
    let data: Vec<_> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mut len = (data.len().div_ceil(3) * 4 + 1) as u32;
    let mut out = vec![0; len as usize];
    if unsafe {
        CryptBinaryToStringA(
            data.as_ptr(),
            data.len() as u32,
            0x40000001,
            out.as_mut_ptr(),
            &mut len,
        )
    } == 0
    {
        return Err(std::io::Error::last_os_error().to_string());
    }
    out.truncate(len as usize);
    String::from_utf8(out)
        .map(serde_json::Value::String)
        .map_err(|e| e.to_string())
}
pub fn bat(i: &serde_json::Value) -> Result<serde_json::Value, String> {
    let (cmd, script, data) = match i["mode"].as_str() {
        Some("DX") if i["did"].as_str().is_some_and(|s| !s.is_empty()) => (
            include_str!("../templates/DX.cmd.in"),
            include_str!("../templates/DX.ps1.in"),
            &i["did"],
        ),
        Some("GL") if i["plan"].as_array().is_some_and(|a| !a.is_empty()) => (
            include_str!("../templates/GL.cmd.in"),
            include_str!("../templates/GL.ps1.in"),
            &i["plan"],
        ),
        Some("DX") => return Err("No PCI hardware ID".into()),
        Some("GL") => return Err("No OpenGL registry operations".into()),
        _ => return Err("Unknown BAT mode".into()),
    };
    let bootstrap = encode(include_str!("../templates/bootstrap.ps1.in"))?;
    let mut output = cmd.replace("ENCODED", bootstrap.as_str().unwrap());
    let script = script.replace(
        "{{DATA}}",
        &format!("'{}'", data.to_string().replace('\'', "''")),
    );
    let encoded = encode(&script)?;
    for part in encoded.as_str().unwrap().as_bytes().chunks(120) {
        output.push_str("::GPU_DATA:");
        output.push_str(std::str::from_utf8(part).unwrap());
        output.push_str("\r\n");
    }
    Ok(output.into())
}
