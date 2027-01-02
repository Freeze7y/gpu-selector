use serde_json::{json, Value};
use std::{ffi::CStr, io, mem, ptr};

type Handle = usize;
type ProbeResult = Result<(), String>;

pub fn run(input: &Value) -> Value {
    let mut result =
        json!({"ok":false,"process_bits":usize::BITS,"limitation":input["limitation"]});
    let status = unsafe {
        match input["kind"].as_str() {
            Some("gl") => gl(&mut result),
            Some("dx") => {
                result["api"] = json!("Direct3D 11");
                dx(&mut result)
            }
            _ => Err("未知探测类型".into()),
        }
    };
    match status {
        Ok(()) => result["ok"] = json!(true),
        Err(message) => result["error"] = json!(message),
    }
    result
}

// Load graphics libraries only in the isolated probe process.
#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryExA(name: *const u8, file: Handle, flags: u32) -> Handle;
    fn FreeLibrary(module: Handle) -> i32;
    fn GetProcAddress(module: Handle, name: *const u8) -> *const ();
    fn GetModuleHandleW(name: *const u16) -> Handle;
}
struct Library(Handle, &'static str);
impl Library {
    unsafe fn load(name: &'static [u8], stage: &'static str) -> Result<Self, String> {
        let handle = LoadLibraryExA(name.as_ptr(), 0, 0x800); // LOAD_LIBRARY_SEARCH_SYSTEM32
        check(handle != 0, stage)?;
        Ok(Self(handle, stage))
    }
    unsafe fn symbol(&self, name: &'static [u8]) -> Result<*const (), String> {
        let addr = GetProcAddress(self.0, name.as_ptr());
        check(!addr.is_null(), self.1)?;
        Ok(addr)
    }
}
impl Drop for Library {
    fn drop(&mut self) {
        unsafe {
            FreeLibrary(self.0);
        }
    }
}
fn check(ok: bool, stage: &str) -> ProbeResult {
    if !ok {
        return Err(format!("{stage}失败：{}", io::Error::last_os_error()));
    }
    Ok(())
}

#[repr(C)]
struct WindowClass {
    style: u32,
    proc: unsafe extern "system" fn(Handle, u32, usize, isize) -> isize,
    class_extra: i32,
    window_extra: i32,
    instance: Handle,
    icon: Handle,
    cursor: Handle,
    brush: Handle,
    menu: *const u16,
    name: *const u16,
}
#[repr(C)]
#[derive(Default)]
struct PixelFormat {
    size: u16,
    version: u16,
    flags: u32,
    pixel_type: u8,
    color_bits: u8,
    channels: [u8; 13],
    depth_bits: u8,
    other: [u8; 4],
    masks: [u32; 3],
}
#[link(name = "user32")]
extern "system" {
    fn DefWindowProcW(hwnd: Handle, msg: u32, w: usize, l: isize) -> isize;
    fn RegisterClassW(class: *const WindowClass) -> u16;
    fn UnregisterClassW(name: *const u16, instance: Handle) -> i32;
    fn CreateWindowExW(
        ex: u32,
        class: *const u16,
        title: *const u16,
        style: u32,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        parent: Handle,
        menu: Handle,
        instance: Handle,
        param: Handle,
    ) -> Handle;
    fn DestroyWindow(window: Handle) -> i32;
    fn GetDC(window: Handle) -> Handle;
    fn ReleaseDC(window: Handle, dc: Handle) -> i32;
}
#[link(name = "gdi32")]
extern "system" {
    fn ChoosePixelFormat(dc: Handle, format: *const PixelFormat) -> i32;
    fn SetPixelFormat(dc: Handle, index: i32, format: *const PixelFormat) -> i32;
}

unsafe fn gl(out: &mut Value) -> ProbeResult {
    let stage = "加载 Windows OpenGL 接口";
    let lib = Library::load(b"opengl32.dll\0", stage)?;
    let create: unsafe extern "system" fn(Handle) -> Handle =
        mem::transmute(lib.symbol(b"wglCreateContext\0")?);
    let activate: unsafe extern "system" fn(Handle, Handle) -> i32 =
        mem::transmute(lib.symbol(b"wglMakeCurrent\0")?);
    let delete: unsafe extern "system" fn(Handle) -> i32 =
        mem::transmute(lib.symbol(b"wglDeleteContext\0")?);
    let get: unsafe extern "system" fn(u32) -> *const i8 =
        mem::transmute(lib.symbol(b"glGetString\0")?);
    let instance = GetModuleHandleW(ptr::null());
    check(instance != 0, stage)?;
    let name: Vec<u16> = format!("GPUSelectorProbe_{:p}\0", out)
        .encode_utf16()
        .collect();
    let class = WindowClass {
        style: 0x20,
        proc: DefWindowProcW,
        class_extra: 0,
        window_extra: 0,
        instance,
        icon: 0,
        cursor: 0,
        brush: 0,
        menu: ptr::null(),
        name: name.as_ptr(),
    };
    check(RegisterClassW(&class) != 0, "注册探测窗口")?;
    let mut dc = 0;
    let mut context = 0;
    let window = CreateWindowExW(0, class.name, ptr::null(), 0, 0, 0, 1, 1, 0, 0, instance, 0);
    let result = (|| {
        check(window != 0, "创建隐藏探测窗口")?;
        dc = GetDC(window);
        check(dc != 0, "获取窗口设备上下文")?;
        let format = PixelFormat {
            size: mem::size_of::<PixelFormat>() as u16,
            version: 1,
            flags: 0x25,
            color_bits: 24,
            depth_bits: 24,
            ..Default::default()
        };
        let index = ChoosePixelFormat(dc, &format);
        check(index != 0, "选择 OpenGL 像素格式")?;
        check(
            SetPixelFormat(dc, index, &format) != 0,
            "设置 OpenGL 像素格式",
        )?;
        context = create(dc);
        check(context != 0, "创建 OpenGL 上下文")?;
        check(activate(dc, context) != 0, "激活 OpenGL 上下文")?;
        for (key, token) in [
            ("vendor", 0x1f00),
            ("renderer", 0x1f01),
            ("version", 0x1f02),
        ] {
            let text = get(token);
            if text.is_null() {
                return Err(format!("读取 OpenGL 渲染器失败：OpenGL 未返回 {key}"));
            }
            out[key] = json!(CStr::from_ptr(text).to_string_lossy());
        }
        Ok(())
    })();
    if context != 0 {
        activate(0, 0);
        delete(context);
    }
    if dc != 0 {
        ReleaseDC(window, dc);
    }
    if window != 0 {
        DestroyWindow(window);
    }
    UnregisterClassW(class.name, instance);
    result
}

#[repr(C)]
struct AdapterDesc {
    name: [u16; 128],
    vendor: u32,
    device: u32,
    subsystem: u32,
    revision: u32,
    video: usize,
    system: usize,
    shared: usize,
    low: u32,
    high: u32,
}
#[repr(C)]
struct TextureDesc {
    width: u32,
    height: u32,
    mips: u32,
    layers: u32,
    format: u32,
    samples: u32,
    quality: u32,
    usage: u32,
    bind: u32,
    cpu: u32,
    misc: u32,
}
#[repr(C)]
struct Mapped {
    data: *const u8,
    pitch: u32,
    depth: u32,
}

#[derive(Default)]
struct Com(Handle);
impl Com {
    unsafe fn slot(&self, index: usize) -> *const () {
        let table = *(self.0 as *const *const *const ());
        *table.add(index)
    }
}
impl Drop for Com {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                let release: unsafe extern "system" fn(Handle) -> u32 =
                    mem::transmute(self.slot(2));
                release(self.0);
            }
        }
    }
}

fn hr(code: i32, stage: &str) -> ProbeResult {
    if code < 0 {
        return Err(format!("{stage}失败：HRESULT 0x{code:08X}"));
    }
    Ok(())
}

unsafe fn dx(out: &mut Value) -> ProbeResult {
    let lib = Library::load(b"d3d11.dll\0", "加载 Direct3D 11")?;
    let create: unsafe extern "system" fn(
        Handle,
        u32,
        Handle,
        u32,
        *const u32,
        u32,
        u32,
        *mut Handle,
        *mut u32,
        *mut Handle,
    ) -> i32 = mem::transmute(lib.symbol(b"D3D11CreateDevice\0")?);
    let mut device = Com::default();
    let mut context = Com::default();
    let mut level = 0;
    // D3D_DRIVER_TYPE_HARDWARE only. WARP would give a false positive.
    hr(
        create(
            0,
            1,
            0,
            0,
            ptr::null(),
            0,
            7,
            &mut device.0,
            &mut level,
            &mut context.0,
        ),
        "创建默认硬件设备",
    )?;
    let version = format!("{}_{}", (level >> 12) & 15, (level >> 8) & 15);
    out["version"] = json!(version);
    out["feature_level"] = json!(version);
    out["feature_level_hex"] = json!(format!("0x{level:04X}"));

    let stage = "读取实际设备对应的 DXGI 适配器";
    let mut dxgi = Com::default();
    let mut adapter = Com::default();
    let mut desc: AdapterDesc = mem::zeroed();
    // IID_IDXGIDevice, native little-endian GUID layout.
    let iid = [0x54ec77fau32, 0x44e61377, 0xfd88328c, 0x4cc8445f];
    let query: unsafe extern "system" fn(Handle, *const u32, *mut Handle) -> i32 =
        mem::transmute(device.slot(0));
    hr(query(device.0, iid.as_ptr(), &mut dxgi.0), stage)?;
    let get_adapter: unsafe extern "system" fn(Handle, *mut Handle) -> i32 =
        mem::transmute(dxgi.slot(7));
    hr(get_adapter(dxgi.0, &mut adapter.0), stage)?;
    let get_desc: unsafe extern "system" fn(Handle, *mut AdapterDesc) -> i32 =
        mem::transmute(adapter.slot(8));
    hr(get_desc(adapter.0, &mut desc), stage)?;
    let name = String::from_utf16_lossy(desc.name.split(|n| *n == 0).next().unwrap());
    let vendor_id = format!("0x{:04X}", desc.vendor);
    out["renderer"] = json!(name);
    out["adapter"] = json!(name);
    out["vendor"] = json!(match desc.vendor {
        0x10de => "NVIDIA",
        0x1002 => "AMD",
        0x8086 => "Intel",
        0x1414 => "Microsoft",
        _ => vendor_id.as_str(),
    });
    out["vendor_id"] = json!(vendor_id);
    out["device_id"] = json!(format!("0x{:04X}", desc.device));
    out["adapter_luid"] = json!(format!("0x{:08X}_0x{:08X}", desc.high, desc.low));
    out["dedicated_video_mib"] = json!(desc.video >> 20);

    let stage = "创建离屏纹理";
    let mut texture = Com::default();
    let mut view = Com::default();
    let mut staging = Com::default();
    let mut spec = TextureDesc {
        width: 2,
        height: 2,
        mips: 1,
        layers: 1,
        format: 28,
        samples: 1,
        quality: 0,
        usage: 0,
        bind: 0x20,
        cpu: 0,
        misc: 0,
    };
    let make_texture: unsafe extern "system" fn(
        Handle,
        *const TextureDesc,
        Handle,
        *mut Handle,
    ) -> i32 = mem::transmute(device.slot(5));
    hr(make_texture(device.0, &spec, 0, &mut texture.0), stage)?;
    let make_view: unsafe extern "system" fn(Handle, Handle, Handle, *mut Handle) -> i32 =
        mem::transmute(device.slot(9));
    hr(make_view(device.0, texture.0, 0, &mut view.0), stage)?;
    spec.usage = 3;
    spec.bind = 0;
    spec.cpu = 0x20000;
    hr(make_texture(device.0, &spec, 0, &mut staging.0), stage)?;

    let stage = "执行离屏清色并回读像素";
    let clear: unsafe extern "system" fn(Handle, Handle, *const f32) =
        mem::transmute(context.slot(50));
    let copy: unsafe extern "system" fn(Handle, Handle, Handle) = mem::transmute(context.slot(47));
    let map: unsafe extern "system" fn(Handle, Handle, u32, u32, u32, *mut Mapped) -> i32 =
        mem::transmute(context.slot(14));
    let unmap: unsafe extern "system" fn(Handle, Handle, u32) = mem::transmute(context.slot(15));
    clear(context.0, view.0, [1., 0., 1., 1.].as_ptr());
    copy(context.0, staging.0, texture.0);
    let mut mapped: Mapped = mem::zeroed();
    hr(map(context.0, staging.0, 0, 1, 0, &mut mapped), stage)?;
    let mut pixels = [[0u8; 4]; 4];
    let valid = !mapped.data.is_null() && mapped.pitch >= 8;
    if valid {
        for row in 0..2 {
            ptr::copy_nonoverlapping(
                mapped.data.add(row * mapped.pitch as usize),
                pixels.as_mut_ptr().add(row * 2).cast::<u8>(),
                8,
            );
        }
    }
    unmap(context.0, staging.0, 0);
    if !valid {
        return Err(format!("{stage}失败：Direct3D 返回无效的像素映射。"));
    }
    let expected = [255, 0, 255, 255];
    let passed = pixels.iter().all(|pixel| *pixel == expected);
    out["render_test"] = json!({"passed":passed,"method":"2×2 RGBA8 离屏纹理清色 → GPU 复制 → CPU 像素回读",
        "expected_rgba":expected,"actual_rgba":pixels[0],"verified_pixels":pixels.len()});
    if !passed {
        return Err(format!("{stage}失败：离屏纹理回读颜色不符合预期。"));
    }
    Ok(())
}
