"""Use the bundled Rust library, or the Python implementation in unbuilt checkouts."""
import ctypes
import json
from pathlib import Path
import sys

_base = Path(__file__).resolve().parent
_frozen = getattr(sys, 'frozen', False)
_path = (_base if _frozen else _base / 'native/target/release') / 'gpu_native.dll'
_lib = None
if _frozen or _path.is_file():
    _lib = ctypes.CDLL(str(_path))
    _lib.gpu_call.argtypes = [ctypes.c_char_p, ctypes.c_size_t]
    _lib.gpu_call.restype = ctypes.c_void_p
    _lib.gpu_free.argtypes = [ctypes.c_void_p]
    _lib.gpu_free.restype = None


def storage(op, **values):
    result = invoke('storage', dict(op=op, **values))
    if result is None:
        return None
    if 'error' in result:
        raise (OSError if op.startswith('save_') or op == 'log' else ValueError)(result['error'])
    return result['data']


def system(op, **values):
    result = invoke('system', dict(op=op, **values))
    if result is None:
        return None
    if 'error' in result:
        raise (ValueError if op == 'profile' else OSError)(result['error'])
    return result['data']


def invoke(name, data):
    if _lib is None:
        return None
    raw = json.dumps([name, data], ensure_ascii=False).encode('utf-8')
    ptr = _lib.gpu_call(raw, len(raw))
    if not ptr:
        raise ValueError('原生模块无法处理此配置，已停止操作。')
    try:
        return json.loads(ctypes.string_at(ptr))
    finally:
        _lib.gpu_free(ptr)
