"""Required Rust-backed unused-group detection for ``Purge Groups``.

Python owns only extracting active object group memberships, marshalling via
ctypes to ``narwhal_pure_core``, and validating the native reply. No Python
fallback implementation remains.
"""
from __future__ import annotations

import array
import ctypes
import os
from pathlib import Path
import sys
import threading
import uuid

_ABI_VERSION = 1
_ENV_PATH = "NARWHAL_PURE_CORE"
_MAX_GROUPS = 1_048_576
_MAX_MEMBERSHIPS = 16_777_216
_I64_MIN = -(1 << 63)
_I64_MAX = (1 << 63) - 1
_SENTINEL_U32 = 0xA5A55A5A
_SENTINEL_LEN = 0xDEAD_BEEF

_U8P = ctypes.POINTER(ctypes.c_uint8)
_I64P = ctypes.POINTER(ctypes.c_int64)
_U32P = ctypes.POINTER(ctypes.c_uint32)
_SIZEP = ctypes.POINTER(ctypes.c_size_t)

# Canonical empty TCODE_LINETYPE_TABLE chunk for openNURBS archive v>=50.
EMPTY_LINETYPE_TABLE_V50 = (
    b"\x23\x00\x00\x10\x0c\x00\x00\x00\x00\x00\x00\x00"
    b"\xff\xff\xff\xff\x00\x00\x00\x00\x00\x00\x00\x00"
)

_lock = threading.Lock()
_cache = None
_lt_cache = None
_native_calls = 0


class NativePurgeGroupsError(RuntimeError):
    """Required native Purge Groups support is missing, stale, or invalid."""


def _library_name():
    if sys.platform == "win32":
        return "narwhal_pure_core.dll"
    if sys.platform == "darwin":
        return "libnarwhal_pure_core.dylib"
    return "libnarwhal_pure_core.so"


def _signature_from_env():
    explicit = os.environ.get(_ENV_PATH)
    if explicit is None:
        return ("packaged", None)
    if explicit == "":
        raise NativePurgeGroupsError(
            "NARWHAL_PURE_CORE is set to an empty string; "
            "refusing to fall back to the packaged library"
        )
    return ("env", explicit)


def _binding():
    global _cache
    signature = _signature_from_env()
    if _cache is not None and _cache[0] == signature:
        return _cache[1]
    path = (Path(signature[1]).expanduser() if signature[0] == "env"
            else Path(__file__).resolve().parent / "native" / _library_name())
    with _lock:
        if _cache is not None and _cache[0] == signature:
            return _cache[1]
        try:
            lib = ctypes.CDLL(str(path))
            version = lib.narwhal_pure_core_abi_version
            version.argtypes, version.restype = [], ctypes.c_uint32
            if version() != _ABI_VERSION:
                raise NativePurgeGroupsError(
                    f"Purge Groups native ABI mismatch: {path}"
                )
            fn = lib.narwhal_pure_core_unused_groups_v1
            fn.argtypes = [
                ctypes.c_size_t,
                _I64P,
                ctypes.c_size_t,
                _U32P,
                ctypes.c_size_t,
                _SIZEP,
            ]
            fn.restype = ctypes.c_int32
        except (AttributeError, OSError) as exc:
            raise NativePurgeGroupsError(
                f"required Purge Groups native library missing or stale: {path}: {exc}"
            ) from exc
        _cache = (signature, fn, lib)
        return fn


def _pack_i64(values):
    if not values:
        return None, None
    if array.array("q").itemsize == 8:
        buf = array.array("q", values)
        view = (ctypes.c_int64 * len(buf)).from_buffer(buf)
        return buf, view
    view = (ctypes.c_int64 * len(values))(*values)
    return view, view


def _alloc_u32(capacity):
    if capacity == 0:
        return None, None
    if array.array("I").itemsize == 4:
        buf = array.array("I", [_SENTINEL_U32]) * capacity
        view = (ctypes.c_uint32 * capacity).from_buffer(buf)
        return buf, view
    buf = (ctypes.c_uint32 * capacity)(*([_SENTINEL_U32] * capacity))
    return buf, buf


def unused_group_indices(group_count, memberships):
    """Return ascending unused group indices in ``0..group_count`` from Rust.

    Out-of-range and duplicate membership entries are handled deterministically
    by ``narwhal_pure_core_unused_groups_v1``.
    """
    global _native_calls
    if type(group_count) is bool or not isinstance(group_count, int):
        raise ValueError("group_count must be an integer")
    if not 0 <= group_count <= _MAX_GROUPS:
        raise ValueError(f"group_count out of bounds: {group_count}")

    normalized = []
    for raw in memberships:
        if len(normalized) >= _MAX_MEMBERSHIPS:
            raise ValueError(f"membership count out of bounds: > {_MAX_MEMBERSHIPS}")
        if type(raw) is bool or not isinstance(raw, int):
            raise TypeError(f"group membership index must be an integer, got {type(raw).__name__}")
        # OURS: integers outside signed 64-bit range cannot index a valid group
        # table (<= _MAX_GROUPS), so pass a deterministic negative sentinel to Rust.
        normalized.append(raw if _I64_MIN <= raw <= _I64_MAX else -1)

    fn = _binding()
    _in_owner, in_ptr = _pack_i64(normalized)
    out_buf, out_ptr = _alloc_u32(group_count)
    out_len = ctypes.c_size_t(_SENTINEL_LEN)

    try:
        code = fn(
            group_count,
            in_ptr,
            len(normalized),
            out_ptr,
            group_count,
            ctypes.byref(out_len),
        )
    except (ctypes.ArgumentError, OSError, TypeError, ValueError) as exc:
        raise NativePurgeGroupsError(f"Purge Groups native ABI call failed: {exc}") from exc

    if code != 0:
        if out_buf is not None and any(v != _SENTINEL_U32 for v in out_buf):
            raise NativePurgeGroupsError("Purge Groups native error wrote output buffer")
        if code == -1 and out_len.value != _SENTINEL_LEN:
            raise NativePurgeGroupsError("Purge Groups native error wrote output length")
        raise NativePurgeGroupsError(f"Purge Groups native protocol failure ({code})")

    count = out_len.value
    if not 0 <= count <= group_count:
        raise NativePurgeGroupsError(f"Purge Groups native returned out-of-range count: {count}")

    result = tuple(int(out_buf[i]) for i in range(count)) if count else ()
    previous = -1
    for idx in result:
        if not previous < idx < group_count:
            raise NativePurgeGroupsError("Purge Groups native returned invalid or unsorted indices")
        previous = idx

    _native_calls += 1
    return result


def unused_linetype_indices(linetype_count, references):
    """Ascending unused linetype-table indices, from the same Rust table-usage engine.

    `Purge Linetypes` asks the same question as `Purge Groups` -- which entries of an
    index-addressed table are referenced by no object or layer -- so it calls the same
    `narwhal_pure_core_unused_groups_v1` export (negative built-in or stale indices and
    indices past the table are ignored by Rust) instead of a second engine.
    """
    return unused_group_indices(linetype_count, references)


def _reset_for_tests():
    global _cache, _lt_cache, _native_calls
    with _lock:
        _cache = None
        _lt_cache = None
        _native_calls = 0


def _linetype_bindings():
    """Bind the additive `.3dm` linetype-table exports on `narwhal_pure_core`."""
    global _lt_cache
    _binding()
    lib = _cache[2]
    if _lt_cache is not None and _lt_cache[0] is lib:
        return _lt_cache[1]
    with _lock:
        if _lt_cache is not None and _lt_cache[0] is lib:
            return _lt_cache[1]
        try:
            extract = lib.narwhal_pure_core_linetype_table_extract_v1
            extract.argtypes = [_U8P, ctypes.c_size_t, _U8P, ctypes.c_size_t, _SIZEP]
            extract.restype = ctypes.c_int32

            validate = lib.narwhal_pure_core_linetype_table_validate_v1
            validate.argtypes = [_U8P, ctypes.c_size_t]
            validate.restype = ctypes.c_int32

            ids = lib.narwhal_pure_core_linetype_table_ids_v1
            ids.argtypes = [_U8P, ctypes.c_size_t, _U8P, ctypes.c_size_t, _SIZEP]
            ids.restype = ctypes.c_int32

            names = lib.narwhal_pure_core_linetype_table_names_v1
            names.argtypes = [_U8P, ctypes.c_size_t, _U8P, ctypes.c_size_t, _SIZEP]
            names.restype = ctypes.c_int32

            splice = lib.narwhal_pure_core_linetype_table_splice_v1
            splice.argtypes = [
                _U8P, ctypes.c_size_t, _U8P, ctypes.c_size_t,
                _U8P, ctypes.c_size_t, _SIZEP,
            ]
            splice.restype = ctypes.c_int32
        except (AttributeError, OSError) as exc:
            raise NativePurgeGroupsError(
                f"required linetype-table native exports missing or stale: {exc}"
            ) from exc
        fns = (extract, validate, ids, names, splice)
        _lt_cache = (lib, fns)
        return fns


def _u8_view(data):
    if not isinstance(data, (bytes, bytearray)):
        raise TypeError(f"expected bytes, got {type(data).__name__}")
    raw = bytes(data)
    if not raw:
        return raw, None
    buf = (ctypes.c_uint8 * len(raw)).from_buffer_copy(raw)
    return buf, buf


def linetype_table_extract(archive_bytes):
    """Extract the raw `TCODE_LINETYPE_TABLE` chunk from `.3dm` bytes via Rust."""
    extract = _linetype_bindings()[0]
    _owner, ptr = _u8_view(archive_bytes)
    out_len = ctypes.c_size_t(0)
    rc = extract(ptr, len(archive_bytes), None, 0, ctypes.byref(out_len))
    if rc == -1:
        raise ValueError("invalid .3dm archive or missing linetype table")
    if rc not in (0, 1):
        raise NativePurgeGroupsError(f"linetype_table_extract protocol error ({rc})")
    needed = out_len.value
    if needed == 0:
        return b""
    out_buf = (ctypes.c_uint8 * needed)()
    rc = extract(ptr, len(archive_bytes), out_buf, needed, ctypes.byref(out_len))
    if rc != 0 or out_len.value != needed:
        raise NativePurgeGroupsError(f"linetype_table_extract failed ({rc})")
    return bytes(out_buf)


def linetype_table_validate(table_bytes):
    """Validate a saved `TCODE_LINETYPE_TABLE` chunk via Rust (raises ValueError)."""
    validate = _linetype_bindings()[1]
    _owner, ptr = _u8_view(table_bytes)
    rc = validate(ptr, len(table_bytes))
    if rc != 0:
        raise ValueError("snapshot contains an invalid linetype table")


def linetype_table_ids(table_bytes):
    """Return linetype `uuid.UUID`s in table order from a table chunk (wrapper-free)."""
    ids_fn = _linetype_bindings()[2]
    _owner, ptr = _u8_view(table_bytes)
    count = ctypes.c_size_t(0)
    rc = ids_fn(ptr, len(table_bytes), None, 0, ctypes.byref(count))
    if rc == -1:
        raise ValueError("invalid linetype table")
    if rc == 0 and count.value == 0:
        return ()
    if rc != 1:
        raise NativePurgeGroupsError(f"linetype_table_ids protocol error ({rc})")
    n = count.value
    out_buf = (ctypes.c_uint8 * (n * 16))()
    rc = ids_fn(ptr, len(table_bytes), out_buf, n * 16, ctypes.byref(count))
    if rc != 0 or count.value != n:
        raise NativePurgeGroupsError(f"linetype_table_ids failed ({rc})")
    raw = bytes(out_buf)
    return tuple(uuid.UUID(bytes_le=raw[i * 16:(i + 1) * 16]) for i in range(n))


def linetype_table_names(table_bytes):
    """Return linetype names in table order from a table chunk (wrapper-free)."""
    names_fn = _linetype_bindings()[3]
    _owner, ptr = _u8_view(table_bytes)
    out_len = ctypes.c_size_t(0)
    rc = names_fn(ptr, len(table_bytes), None, 0, ctypes.byref(out_len))
    if rc == -1:
        raise ValueError("invalid linetype table")
    if rc == 0 and out_len.value == 0:
        return ()
    if rc != 1:
        raise NativePurgeGroupsError(f"linetype_table_names protocol error ({rc})")
    needed = out_len.value
    out_buf = (ctypes.c_uint8 * needed)()
    rc = names_fn(ptr, len(table_bytes), out_buf, needed, ctypes.byref(out_len))
    if rc != 0 or out_len.value != needed:
        raise NativePurgeGroupsError(f"linetype_table_names failed ({rc})")
    raw = bytes(out_buf)
    if not raw.endswith(b"\x00"):
        raise NativePurgeGroupsError("linetype_table_names returned unterminated payload")
    return tuple(part.decode("utf-8") for part in raw[:-1].split(b"\x00"))


def linetype_table_splice(archive_bytes, table_bytes):
    """Splice a saved `TCODE_LINETYPE_TABLE` chunk into `.3dm` bytes via Rust."""
    splice = _linetype_bindings()[4]
    _a_owner, a_ptr = _u8_view(archive_bytes)
    _t_owner, t_ptr = _u8_view(table_bytes)
    out_len = ctypes.c_size_t(0)
    rc = splice(a_ptr, len(archive_bytes), t_ptr, len(table_bytes), None, 0, ctypes.byref(out_len))
    if rc == -1:
        raise ValueError("invalid .3dm archive or linetype table for splice")
    if rc != 1:
        raise NativePurgeGroupsError(f"linetype_table_splice protocol error ({rc})")
    needed = out_len.value
    out_buf = (ctypes.c_uint8 * needed)()
    rc = splice(
        a_ptr, len(archive_bytes), t_ptr, len(table_bytes),
        out_buf, needed, ctypes.byref(out_len),
    )
    if rc != 0 or out_len.value != needed:
        raise NativePurgeGroupsError(f"linetype_table_splice failed ({rc})")
    return bytes(out_buf)


def unused_material_indices(material_count, references):
    """Ascending unused material-table indices, from the same Rust table-usage engine.

    `Purge Materials` asks the same question as `Purge Groups` -- which entries of an
    index-addressed table no object or layer refers to -- so it calls the same
    `narwhal_pure_core_unused_groups_v1` export (negative "no material" indices and indices
    past the table are ignored by Rust) instead of a second engine.
    """
    return unused_group_indices(material_count, references)
