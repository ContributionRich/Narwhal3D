"""`SelAll` / `SelNone` / `Invert` selection logic (native Rust ABI adapter).

Stable deduplication and set difference run in ``native/pure_core``
(``sel_commands.rs``). This module retains only host admission, ctypes buffer
marshaling, reply validation, and the ``COMMANDS`` dispatch table; there is no
Python fallback. Callers remain responsible for document visibility/lock
filtering before passing ``all_names``.
"""
from __future__ import annotations

import array
import ctypes
import os
from pathlib import Path
import sys
import threading

_ABI_VERSION = 1
_SEL_ABI_VERSION = 1
_ENV_PATH = "NARWHAL_PURE_CORE"
_MAX_NAMES = 1_000_000
_MAX_CONCAT_BYTES = 64 * 1024 * 1024

_lock = threading.Lock()
_cache = None  # (signature, library, dedup_fn, invert_fn, none_fn)
_native_sel_calls = 0


def _library_name() -> str:
    if sys.platform == "win32":
        return "narwhal_pure_core.dll"
    if sys.platform == "darwin":
        return "libnarwhal_pure_core.dylib"
    return "libnarwhal_pure_core.so"


def _binding():
    global _cache
    explicit = os.environ.get(_ENV_PATH)
    signature = explicit or None
    cached = _cache
    if cached is not None and cached[0] == signature:
        return cached
    with _lock:
        cached = _cache
        if cached is not None and cached[0] == signature:
            return cached
        path = (
            Path(explicit).expanduser()
            if explicit
            else Path(__file__).resolve().parent / "native" / _library_name()
        )
        try:
            lib = ctypes.CDLL(str(path))
            core_ver = lib.narwhal_pure_core_abi_version
            core_ver.argtypes, core_ver.restype = [], ctypes.c_uint32
            if core_ver() != _ABI_VERSION:
                raise RuntimeError("Stale Rust pure-core ABI; not replayed")
            sel_ver = lib.narwhal_pure_core_sel_commands_abi_version
            sel_ver.argtypes, sel_ver.restype = [], ctypes.c_uint32
            if sel_ver() != _SEL_ABI_VERSION:
                raise RuntimeError("Stale Rust sel_commands ABI; not replayed")
            u8_p = ctypes.POINTER(ctypes.c_uint8)
            i64_p = ctypes.POINTER(ctypes.c_int64)
            u64_p = ctypes.POINTER(ctypes.c_uint64)
            dedup_fn = lib.narwhal_pure_core_sel_dedup_v1
            dedup_fn.argtypes = [
                u8_p, ctypes.c_size_t, i64_p, ctypes.c_size_t,
                u64_p, ctypes.c_size_t, u64_p,
            ]
            dedup_fn.restype = ctypes.c_int32
            invert_fn = lib.narwhal_pure_core_sel_invert_v1
            invert_fn.argtypes = [
                u8_p, ctypes.c_size_t, i64_p, ctypes.c_size_t,
                u8_p, ctypes.c_size_t, i64_p, ctypes.c_size_t,
                u64_p, ctypes.c_size_t, u64_p,
            ]
            invert_fn.restype = ctypes.c_int32
            none_fn = lib.narwhal_pure_core_sel_none_v1
            none_fn.argtypes = [u64_p]
            none_fn.restype = ctypes.c_int32
        except (OSError, AttributeError) as exc:
            raise RuntimeError(
                f"Required Rust sel_commands ABI unavailable ({path}); not replayed"
            ) from exc
        _cache = (signature, lib, dedup_fn, invert_fn, none_fn)
        return _cache


def _pack(items):
    seq = list(items or ())
    count = len(seq)
    if count > _MAX_NAMES:
        raise ValueError(f"selection input exceeds {_MAX_NAMES} names")
    if not count:
        return seq, None, 0, None, 0, ()
    encoded = []
    lengths = array.array("q")
    total = 0
    for name in seq:
        if not isinstance(name, str):
            raise TypeError(f"object name must be str, got {type(name).__name__}")
        raw = name.encode("utf-8", "surrogatepass")
        total += len(raw)
        if total > _MAX_CONCAT_BYTES:
            raise ValueError(f"selection input exceeds {_MAX_CONCAT_BYTES} bytes")
        encoded.append(raw)
        lengths.append(len(raw))
    concat = bytearray().join(encoded)
    c_view = (ctypes.c_uint8 * total).from_buffer(concat) if total else None
    l_view = (ctypes.c_int64 * count).from_buffer(lengths)
    return seq, c_view, total, l_view, count, (concat, lengths)


def _gather(seq, count, out_arr, out_count):
    global _native_sel_calls
    n = out_count.value
    if n > count:
        raise RuntimeError(f"Invalid Rust sel_commands count {n} > {count}")
    result = []
    for i in range(n):
        idx = out_arr[i]
        if idx >= count:
            raise RuntimeError(f"Invalid Rust sel_commands index {idx} >= {count}")
        result.append(seq[idx])
    _native_sel_calls += 1
    return result


def _names(names):
    """A stable, de-duplicated list of names, in first-seen order."""
    _, _, dedup_fn, _, _ = _binding()
    seq, c_view, total, l_view, count, _keepalive = _pack(names)
    out_arr = (ctypes.c_uint64 * count)() if count else None
    out_count = ctypes.c_uint64(0)
    rc = dedup_fn(c_view, total, l_view, count, out_arr, count, ctypes.byref(out_count))
    if rc != 0:
        raise RuntimeError(f"Native sel_dedup failed (code={rc})")
    return _gather(seq, count, out_arr, out_count)


def sel_all(all_names, selected=None):
    """`SelAll`: every object in the document, in document order."""
    return _names(all_names)


def sel_none(all_names=None, selected=None):
    """`SelNone`: an empty selection."""
    global _native_sel_calls
    _, _, _, _, none_fn = _binding()
    out_count = ctypes.c_uint64(1)
    rc = none_fn(ctypes.byref(out_count))
    if rc != 0 or out_count.value != 0:
        raise RuntimeError(f"Native sel_none failed (code={rc}, count={out_count.value})")
    _native_sel_calls += 1
    return []


def invert(all_names, selected=None):
    """`Invert`: every object in `all_names` not in `selected`, in document order."""
    _, _, _, invert_fn, _ = _binding()
    seq, ac_view, a_total, al_view, a_count, _ka1 = _pack(all_names)
    _, sc_view, s_total, sl_view, s_count, _ka2 = _pack(selected)
    out_arr = (ctypes.c_uint64 * a_count)() if a_count else None
    out_count = ctypes.c_uint64(0)
    rc = invert_fn(
        ac_view, a_total, al_view, a_count,
        sc_view, s_total, sl_view, s_count,
        out_arr, a_count, ctypes.byref(out_count),
    )
    if rc != 0:
        raise RuntimeError(f"Native sel_invert failed (code={rc})")
    return _gather(seq, a_count, out_arr, out_count)


COMMANDS = {
    "selall": sel_all,
    "selnone": sel_none,
    "invert": invert,
}
