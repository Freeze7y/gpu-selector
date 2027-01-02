"""Entry point for the bundled, isolated 32-bit OpenGL probe."""
import json
from pathlib import Path
import sys


def probe32():
    import ctypes
    base = Path(__file__).resolve().parent
    path = base / 'gpu_native.dll'
    if not path.is_file():
        path = base.parent / 'native/target/i686-pc-windows-msvc/release/gpu_native.dll'
    limitation = ('仅代表本次 32 位探测进程的 OpenGL 渲染器；'
                  '不能证明其他程序、64 位程序或 DirectX/Vulkan 使用同一显卡。')
    if not path.is_file():
        from gl_probe import probe
        result = probe()
        result['limitation'] = limitation
        return result

    lib = ctypes.CDLL(str(path))
    lib.gpu_call.argtypes = [ctypes.c_char_p, ctypes.c_size_t]
    lib.gpu_call.restype = ctypes.c_void_p
    lib.gpu_free.argtypes = [ctypes.c_void_p]
    lib.gpu_free.restype = None
    data = json.dumps(['probes', {'kind': 'gl', 'limitation': limitation}]).encode()
    ptr = lib.gpu_call(data, len(data))
    if not ptr:
        return {'ok': False, 'process_bits': 32, 'error': '32 位原生探测失败。'}
    try:
        return json.loads(ctypes.string_at(ptr))
    finally:
        lib.gpu_free(ptr)


def main():
    sys.dont_write_bytecode = True
    if len(sys.argv) != 2:
        raise SystemExit('Usage: python.exe runner.py output.json')
    if sys.maxsize > 2**32:
        result = {'ok': False, 'api': 'OpenGL', 'process_bits': 64,
                  'error': '32 位探针必须使用附带的 32 位 Python 运行时。'}
    else:
        result = probe32()
        result['api'] = 'OpenGL'
    Path(sys.argv[1]).write_text(json.dumps(result, ensure_ascii=False, indent=2),
                               encoding='utf-8')


if __name__ == '__main__':
    main()

