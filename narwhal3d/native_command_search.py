"""ctypes adapter for the Rust command-name search (the only implementation).

The Python twin in cmdbar.py is retired (ledger: command-search-matching). Rust
handles every table size and UTF-8 text; anything it cannot answer -- a missing
library, a size cap, a usage count beyond i64, a malformed reply -- is refused
by name with :class:`CommandSearchUnavailable`, never computed in Python.
"""
from __future__ import annotations

import array
import ctypes
import os
from pathlib import Path
import sys
import threading

_ABI = 1
_ENV = "NARWHAL_PURE_CORE"
_lock = threading.Lock()
_signature = None
_binding = None
_fuzzy_signature = None
_fuzzy_binding = None
_pack_cache = {"names": None, "packed": None}
# Admission bounds mirror native/pure_core/src/command_search.rs (OURS); checked before packing.
_MAX_QUERY_BYTES = 4096
_MAX_NAMES = 65536
_MAX_CONCAT_BYTES = 16 * 1024 * 1024
_native_prefix_calls = 0
_native_fuzzy_calls = 0


class CommandSearchUnavailable(RuntimeError):
    """The required Rust command search cannot answer this query."""


def _library_name():
    if sys.platform == "win32":
        return "narwhal_pure_core.dll"
    if sys.platform == "darwin":
        return "libnarwhal_pure_core.dylib"
    return "libnarwhal_pure_core.so"


_P = ctypes.POINTER
_PREFIX_ARGS = [_P(ctypes.c_ubyte), ctypes.c_size_t, _P(ctypes.c_ubyte), ctypes.c_size_t,
                _P(ctypes.c_int64), ctypes.c_size_t, _P(ctypes.c_uint64), ctypes.c_size_t,
                _P(ctypes.c_uint64)]
_FUZZY_ARGS = [_P(ctypes.c_ubyte), ctypes.c_size_t, _P(ctypes.c_ubyte), ctypes.c_size_t,
               _P(ctypes.c_int64), _P(ctypes.c_int64), ctypes.c_size_t, _P(ctypes.c_uint64),
               ctypes.c_size_t, _P(ctypes.c_uint64), _P(ctypes.c_uint64)]


def _load(symbol, argtypes):
    """The ABI-checked export from ``NARWHAL_PURE_CORE`` or the packaged library."""
    explicit = os.environ.get(_ENV)
    path = Path(explicit).expanduser() if explicit else (
        Path(__file__).resolve().parent / "native" / _library_name())
    if not path.is_file():
        return None
    try:
        library = ctypes.CDLL(str(path))
        version = library.narwhal_pure_core_abi_version
        version.argtypes = []
        version.restype = ctypes.c_uint32
        if version() != _ABI:
            return None
        fn = getattr(library, symbol)
    except (AttributeError, OSError):
        return None
    fn.argtypes = argtypes
    fn.restype = ctypes.c_int32
    return fn


def _prefix_binding():
    global _signature, _binding
    signature = os.environ.get(_ENV) or "<packaged>"
    with _lock:
        if _signature != signature:
            _signature, _binding = signature, _load(
                "narwhal_pure_core_command_prefix", _PREFIX_ARGS)
        return _binding


def _fuzzy_binding_for_library():
    global _fuzzy_signature, _fuzzy_binding
    signature = os.environ.get(_ENV) or "<packaged>"
    with _lock:
        if _fuzzy_signature != signature:
            _fuzzy_signature, _fuzzy_binding = signature, _load(
                "narwhal_pure_core_command_fuzzy", _FUZZY_ARGS)
        return _fuzzy_binding


def _refuse(reason):
    raise CommandSearchUnavailable(f"native command search: {reason}")


def _query_bytes(text, names):
    try:
        query = text.encode("utf-8")
    except UnicodeEncodeError:
        _refuse("query is not encodable as UTF-8")
    if len(query) > _MAX_QUERY_BYTES:
        _refuse(f"query exceeds {_MAX_QUERY_BYTES} bytes")
    if len(names) > _MAX_NAMES:
        _refuse(f"more than {_MAX_NAMES} names")
    return query


def _pack(names):
    names = tuple(names)
    if _pack_cache["names"] == names:
        return _pack_cache["packed"]
    if not all(isinstance(name, str) for name in names):
        _refuse("names must be str")
    # UTF-8 is never shorter than the code-point count; refuse before encoding anything huge.
    if sum(map(len, names)) > _MAX_CONCAT_BYTES:
        _refuse(f"names exceed {_MAX_CONCAT_BYTES} bytes")
    try:
        encoded = [name.encode("utf-8") for name in names]
    except UnicodeEncodeError:
        _refuse("a name is not encodable as UTF-8")
    lengths = array.array("q", map(len, encoded))
    if sum(lengths) > _MAX_CONCAT_BYTES:
        _refuse(f"names exceed {_MAX_CONCAT_BYTES} bytes")
    concat = bytearray(b"".join(encoded))
    packed = (
        names,
        concat,
        lengths,
        (ctypes.c_ubyte * len(concat)).from_buffer(concat),
        (ctypes.c_int64 * len(lengths)).from_buffer(lengths),
    )
    _pack_cache["names"], _pack_cache["packed"] = names, packed
    return packed


def prefix_matches(prefix, names):
    """Ordered names matching ``prefix`` (case-insensitive), computed in Rust."""
    global _native_prefix_calls
    if not isinstance(prefix, str):
        _refuse("query must be str")
    names = tuple(names)
    if not prefix:
        return []
    query = _query_bytes(prefix, names)
    fn = _prefix_binding()
    if fn is None:
        _refuse("pure-core library or command_prefix export unavailable")
    _names, concat, _lengths, concat_view, lengths_view = _pack(names)
    query_buffer = bytearray(query)
    query_view = (ctypes.c_ubyte * len(query_buffer)).from_buffer(query_buffer)
    output = array.array("Q", [0]) * len(names)
    output_view = (ctypes.c_uint64 * len(output)).from_buffer(output)
    count = ctypes.c_uint64(0)
    try:
        code = fn(query_view, len(query), concat_view, len(concat), lengths_view,
                  len(names), output_view, len(output), ctypes.byref(count))
    except Exception as error:  # noqa: BLE001 -- refused by name, never computed in Python
        raise CommandSearchUnavailable(f"native command search: command_prefix failed ({error})") from error
    used = int(count.value)
    if code != 0 or used > len(names):
        _refuse(f"command_prefix returned code {code} with {used} rows")
    indices = tuple(int(value) for value in output[:used])
    if (len(set(indices)) != len(indices)
            or any(index < 0 or index >= len(names) for index in indices)):
        _refuse("command_prefix returned invalid indices")
    _native_prefix_calls += 1
    return [names[index] for index in indices]


def fuzzy_matches(typed, names, usage=None):
    """``(exact_prefix, inexact)`` fuzzy lists, computed in Rust."""
    global _native_fuzzy_calls
    if not isinstance(typed, str):
        _refuse("query must be str")
    names = tuple(names)
    if not typed:
        return ([], [])
    query = _query_bytes(typed, names)
    fn = _fuzzy_binding_for_library()
    if fn is None:
        _refuse("pure-core library or command_fuzzy export unavailable")
    _names, concat, _lengths, concat_view, lengths_view = _pack(names)
    try:
        usage_values = array.array("q", (usage.get(name, 0) if usage else 0
                                          for name in names))
    except (AttributeError, OverflowError, TypeError, ValueError) as error:
        raise CommandSearchUnavailable(
            f"native command search: usage counts must be i64 integers ({error})") from error
    query_buffer = bytearray(query)
    query_view = (ctypes.c_ubyte * len(query_buffer)).from_buffer(query_buffer)
    usage_view = (ctypes.c_int64 * len(usage_values)).from_buffer(usage_values)
    output = array.array("Q", [0]) * len(names)
    output_view = (ctypes.c_uint64 * len(output)).from_buffer(output)
    exact_count = ctypes.c_uint64(0)
    total_count = ctypes.c_uint64(0)
    try:
        code = fn(query_view, len(query), concat_view, len(concat), lengths_view,
                  usage_view, len(names), output_view, len(output),
                  ctypes.byref(exact_count), ctypes.byref(total_count))
    except Exception as error:  # noqa: BLE001 -- refused by name, never computed in Python
        raise CommandSearchUnavailable(f"native command search: command_fuzzy failed ({error})") from error
    exact_used = int(exact_count.value)
    total_used = int(total_count.value)
    if code != 0 or exact_used > total_used or total_used > len(names):
        _refuse(f"command_fuzzy returned code {code} with {exact_used}/{total_used} rows")
    indices = tuple(int(value) for value in output[:total_used])
    if (len(set(indices)) != len(indices)
            or any(index < 0 or index >= len(names) for index in indices)):
        _refuse("command_fuzzy returned invalid indices")
    _native_fuzzy_calls += 1
    exact = [names[index] for index in indices[:exact_used]]
    inexact = [names[index] for index in indices[exact_used:]]
    return exact, inexact


def _reset_for_tests():
    global _signature, _binding, _fuzzy_signature, _fuzzy_binding
    global _native_prefix_calls, _native_fuzzy_calls
    with _lock:
        _signature = None
        _binding = None
        _fuzzy_signature = None
        _fuzzy_binding = None
        _native_prefix_calls = 0
        _native_fuzzy_calls = 0
        _pack_cache["names"] = None
        _pack_cache["packed"] = None
