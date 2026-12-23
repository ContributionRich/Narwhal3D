"""Checked native implementations for selected pure parsing/interchange workloads.

This is a typed FFI adapter over the ``native/pure_core`` C ABI (see
``native/pure_core/README.md``). It owns no document geometry and never lets a
Rust-owned pointer cross the call. Python marshals caller-owned buffers and
validates native output before returning host objects. A route that cannot
answer returns ``None`` and its caller refuses by name (OBJ decode, joinchain,
the OBJ packer); required format encoders live in separate adapters, not here.

Discovery is deliberately conservative and matches ``native_selection.py``:
the library is loaded only from the explicit ``NARWHAL_PURE_CORE`` path, or
from the adjacent packaged location. There is no other auto-discovery and no binary is enabled by
assumption. Any discovery, ABI, input, or call failure returns ``None``; the
retired Python parsers are not run in its place.

Native and Python results are byte/structure-identical. Only routes that a production
module calls live here; direct routes no production path could activate (the legacy
macro-plan, SVG-path and packed import routes) are retired, see
``docs/PYTHON_RETIREMENT.md``.

STL codecs and OBJ/DXF/vector encoding use separate required adapters.
This module retains optional OBJ decoding; missing exports affect only
that format and operation.
"""
from __future__ import annotations

import array
import ctypes
import functools
import itertools
import json
import math
import os
import struct
import sys
import threading
from pathlib import Path
from typing import Any, Optional

_ABI_VERSION = 1
_ENV_PATH = "NARWHAL_PURE_CORE"
_DoubleP = ctypes.POINTER(ctypes.c_double)
_ByteP = ctypes.POINTER(ctypes.c_ubyte)
_UInt32P = ctypes.POINTER(ctypes.c_uint32)
_SizeP = ctypes.POINTER(ctypes.c_size_t)
_lock = threading.Lock()
_signature: str | None = None
_native_binding: Any = None
_status = "not checked"
_native_decode_obj_calls = 0

# Adapter-side resource ceilings. They are intentionally below address-space
# limits: interchange files above 512 MiB and native outputs above 512 MiB use
# the complete Python fallback instead of trusting a two-pass ABI allocation.
# Structured parsers share Rust's practical 1 MiB text-input limit and cap JSON
# at 64 MiB. Count limits keep native packing below ordinary workstation-scale
# memory use while leaving room for multi-million-facet production exports.
_MAX_INTERCHANGE_INPUT_BYTES = 512 * 1024 * 1024
_MAX_NATIVE_OUTPUT_BYTES = 512 * 1024 * 1024
_MAX_STRUCTURED_INPUT_BYTES = 1 * 1024 * 1024
_MAX_STRUCTURED_OUTPUT_BYTES = 64 * 1024 * 1024
_MAX_OBJ_MESHES = 1_000_000
_MAX_OBJ_VERTICES = 5_000_000
_MAX_OBJ_FACES = 5_000_000
_MAX_OBJ_FACE_INDICES = 20_000_000
_MAX_NAME_BYTES = 64 * 1024 * 1024


def _size_is_bounded(size: int, derived_limit: int,
                     absolute_limit: int = _MAX_NATIVE_OUTPUT_BYTES) -> bool:
    """Whether an untrusted native size is practical and input-derived."""
    return (isinstance(size, int) and 0 <= size <= absolute_limit
            and size <= derived_limit and size <= sys.maxsize)


def _byte_input(data, cap: int = _MAX_INTERCHANGE_INPUT_BYTES):
    """Return a mutable contiguous bytearray and ctypes view, or ``None``.

    ``from_buffer`` exposes one C-contiguous span without the per-byte Python
    argument expansion of ``(c_ubyte * n)(*data)``.
    """
    if not isinstance(data, (bytes, bytearray)):
        return None
    n = len(data)
    if n > cap:
        return None
    owned = bytearray(data)
    view = (ctypes.c_ubyte * n).from_buffer(owned)
    return owned, view, n


def _bounded_utf8(text):
    """Encode a structured-parser input within the shared 1 MiB cap."""
    if not isinstance(text, str) or len(text) > _MAX_STRUCTURED_INPUT_BYTES:
        return None
    encoded = text.encode("utf-8")
    if len(encoded) > _MAX_STRUCTURED_INPUT_BYTES:
        return None
    return (encoded, len(encoded)) if encoded else (None, 0)


def _json_without_duplicate_keys(payload: bytes):
    def object_hook(pairs):
        out = {}
        for key, value in pairs:
            if key in out:
                raise ValueError("duplicate JSON key %r" % key)
            out[key] = value
        return out

    return json.loads(payload, object_pairs_hook=object_hook)


def _has_exact_keys(value, required, optional=()) -> bool:
    return (isinstance(value, dict) and set(required) <= set(value)
            and set(value) <= set(required) | set(optional))


def _is_bool(value) -> bool:
    return type(value) is bool


def _valid_prefixes(value) -> bool:
    return (isinstance(value, list)
            and all(isinstance(p, str) and len(p) == 1
                    and p in "!'-_&*~#%" for p in value))


def _validate_macro_json(payload: bytes, lossless: bool) -> bool:
    """Strictly validate native tokenizer JSON before accepting success."""
    try:
        steps = _json_without_duplicate_keys(payload)
    except (TypeError, ValueError, UnicodeError, json.JSONDecodeError):
        return False
    if not isinstance(steps, list):
        return False
    extra_flags = {"history_lock_off", "repeat", "suppress_options",
                   "history_on", "history_off"}
    for step in steps:
        if not isinstance(step, dict) or not isinstance(step.get("kind"), str):
            return False
        kind = step["kind"]
        if kind == "cancel":
            if set(step) != {"kind"}:
                return False
        elif kind == "command":
            required = {"kind", "name", "dash", "underscore", "transparent"}
            if lossless:
                required.add("prefixes")
            if not _has_exact_keys(step, required, extra_flags):
                return False
            if (not isinstance(step["name"], str) or not step["name"]
                    or not step["name"][0].isalpha()):
                return False
            if not all(_is_bool(step[k]) for k in
                       {"dash", "underscore", "transparent"}):
                return False
            if not all(_is_bool(step[k]) for k in extra_flags if k in step):
                return False
            if lossless and not _valid_prefixes(step["prefixes"]):
                return False
        elif kind in {"pause", "enter"}:
            expected = {"kind", "special", "prefixes"} if lossless else {"kind"}
            if set(step) != expected:
                return False
            if lossless:
                allowed = ({"pause", "multipause"} if kind == "pause"
                           else {"enter", "enterend"})
                if (not isinstance(step["special"], str)
                        or step["special"].casefold() not in allowed
                        or not _valid_prefixes(step["prefixes"])):
                    return False
        elif kind == "text":
            if set(step) != {"kind", "value"} or not isinstance(step["value"], str):
                return False
        elif kind == "option":
            expected = {"kind", "name", "value", "prefixes"} if lossless else {
                "kind", "name", "value"}
            if (set(step) != expected or not isinstance(step["name"], str)
                    or not isinstance(step["value"], str)):
                return False
            if lossless and not _valid_prefixes(step["prefixes"]):
                return False
        else:
            return False
    return True


@functools.lru_cache(maxsize=128)
def _cached_macro_json(payload: bytes, lossless: bool) -> bool:
    return _validate_macro_json(payload, lossless)


def _valid_macro_json(payload: bytes, lossless: bool) -> bool:
    if len(payload) <= 64 * 1024:
        return _cached_macro_json(payload, lossless)
    return _validate_macro_json(payload, lossless)


def _validate_macro_plan_json(payload: bytes) -> bool:
    """Strictly validate native planner JSON before accepting success."""
    try:
        actions = _json_without_duplicate_keys(payload)
    except (TypeError, ValueError, UnicodeError, json.JSONDecodeError):
        return False
    if not isinstance(actions, list):
        return False
    extra_flags = {"history_lock_off", "repeat", "suppress_options",
                   "history_on", "history_off"}
    for action in actions:
        if not isinstance(action, dict) or not isinstance(action.get("action"), str):
            return False
        kind = action["action"]
        if kind == "cancel":
            if set(action) != {"action", "prefixes"} or action["prefixes"] != ["!"]:
                return False
        elif kind == "command":
            required = {"action", "name", "prefixes", "dash", "underscore",
                        "transparent"}
            if not _has_exact_keys(action, required, extra_flags):
                return False
            if (not isinstance(action["name"], str) or not action["name"]
                    or not action["name"][0].isalpha()
                    or not _valid_prefixes(action["prefixes"])):
                return False
            if not all(_is_bool(action[k]) for k in
                       {"dash", "underscore", "transparent"}):
                return False
            if not all(_is_bool(action[k]) for k in extra_flags if k in action):
                return False
        elif kind in {"pause", "enter"}:
            if set(action) != {"action", "special", "prefixes"}:
                return False
            allowed = ({"pause", "multipause"} if kind == "pause"
                       else {"enter", "enterend"})
            if (not isinstance(action["special"], str)
                    or action["special"].casefold() not in allowed
                    or not _valid_prefixes(action["prefixes"])):
                return False
        elif kind == "text":
            if (set(action) != {"action", "value"}
                    or not isinstance(action["value"], str)):
                return False
        elif kind == "option":
            if (set(action) != {"action", "name", "value", "prefixes"}
                    or not isinstance(action["name"], str) or not action["name"]
                    or not isinstance(action["value"], str)
                    or not _valid_prefixes(action["prefixes"])):
                return False
        else:
            return False
    return True


@functools.lru_cache(maxsize=128)
def _cached_macro_plan_json(payload: bytes) -> bool:
    return _validate_macro_plan_json(payload)


def _valid_macro_plan_json(payload: bytes) -> bool:
    if len(payload) <= 64 * 1024:
        return _cached_macro_plan_json(payload)
    return _validate_macro_plan_json(payload)


def _library_name() -> str:
    if sys.platform == "win32":
        return "narwhal_pure_core.dll"
    return "libnarwhal_pure_core.so"


# The adjacent "verified library" slot. It is empty until a later
# release-integration task owns copying a verified build next to the package;
# until then discovery falls through to ``unavailable`` and the Python writer
# is used. See ``native/selection_core``'s same slot for the pattern.
_PACKAGED_LIBRARY = Path(__file__).resolve().parent / "native" / _library_name()


def _binding():
    """Return optional OBJ decode handles and path, or ``None``.

    The three slots are ``(obj_decode_size, obj_decode, path)``.
    Missing exports affect only that format/operation. Retired STL/OBJ/DXF/vector
    encoders are not prerequisites.
    """
    global _signature, _native_binding, _status
    explicit = os.environ.get(_ENV_PATH)
    signature = explicit or "<packaged>"
    if _signature == signature:
        return _native_binding
    with _lock:
        if _signature == signature:
            return _native_binding
        candidates = ((Path(explicit).expanduser(),) if explicit
                      else (_PACKAGED_LIBRARY,))
        _signature = signature
        _native_binding = None
        _status = "native pure-core library unavailable"
        for path in candidates:
            if not path.is_file():
                continue
            try:
                library = ctypes.CDLL(str(path))
                version = library.narwhal_pure_core_abi_version
                version.argtypes = []
                version.restype = ctypes.c_uint32
                if version() != _ABI_VERSION:
                    _status = f"native pure-core ABI mismatch: {path}"
                    continue
            except (AttributeError, OSError) as exc:
                _status = f"native pure-core load failed: {exc}"
                continue
            # OBJ exports are optional.
            obj_dsize = obj_dec = None
            try:
                obj_dsize = library.narwhal_pure_core_obj_decode_size
                obj_dsize.argtypes = [_ByteP, ctypes.c_size_t]
                obj_dsize.restype = ctypes.c_int64
                obj_dec = library.narwhal_pure_core_obj_decode
                obj_dec.argtypes = [_ByteP, ctypes.c_size_t, _ByteP, ctypes.c_size_t]
                obj_dec.restype = ctypes.c_int32
            except (AttributeError, OSError):
                pass  # OBJ decode exports absent: decode falls back
            _native_binding = (obj_dsize, obj_dec, path)
            _status = f"ready: {path}"
            return _native_binding
        return None


def available() -> bool:
    """Whether an ABI-compatible shared OBJ decode library is available."""
    return _binding() is not None


def backend_status() -> str:
    """A diagnostic status; absence is not a feature failure (Python fallback)."""
    _binding()
    return _status


# ---------------------------------------------------------------------------
# CPlane-aware Grid Snap. Rust owns frame validation, projection, rounding and
# world reconstruction. Python only marshals five fixed caller-owned arrays and
# returns ``None`` on unavailable/old/malformed/error paths; there is deliberately
# no Python geometry fallback here.
# ---------------------------------------------------------------------------

_gs_signature: str | None = None
_gs_binding: Any = None
_gs3_signature: str | None = None
_gs3_binding: Any = None
_native_gridsnap_calls = 0
_native_gridsnap3_calls = 0


def _gridsnap_binding():
    """Return the optional ABI-1 Grid Snap export, or ``None``."""
    global _gs_signature, _gs_binding
    explicit = os.environ.get(_ENV_PATH)
    signature = explicit or "<packaged>"
    if _gs_signature == signature:
        return _gs_binding
    with _lock:
        if _gs_signature == signature:
            return _gs_binding
        _gs_signature = signature
        _gs_binding = None
        candidates = ((Path(explicit).expanduser(),) if explicit
                      else (_PACKAGED_LIBRARY,))
        for path in candidates:
            if not path.is_file():
                continue
            try:
                library = ctypes.CDLL(str(path))
                version = library.narwhal_pure_core_abi_version
                version.argtypes = []
                version.restype = ctypes.c_uint32
                if version() != _ABI_VERSION:
                    continue
                function = library.narwhal_pure_core_grid_snap
                function.argtypes = [
                    _DoubleP, _DoubleP, _DoubleP, _DoubleP, _DoubleP,
                    ctypes.c_double, _DoubleP,
                ]
                function.restype = ctypes.c_int32
            except (AttributeError, OSError):
                continue
            _gs_binding = function
            return function
        return None


def _gridsnap3_binding():
    """Return the additive ABI-1 three-dimensional Grid Snap export, or ``None``."""
    global _gs3_signature, _gs3_binding
    explicit = os.environ.get(_ENV_PATH)
    signature = explicit or "<packaged>"
    if _gs3_signature == signature:
        return _gs3_binding
    with _lock:
        if _gs3_signature == signature:
            return _gs3_binding
        _gs3_signature = signature
        _gs3_binding = None
        candidates = ((Path(explicit).expanduser(),) if explicit
                      else (_PACKAGED_LIBRARY,))
        for path in candidates:
            if not path.is_file():
                continue
            try:
                library = ctypes.CDLL(str(path))
                version = library.narwhal_pure_core_abi_version
                version.argtypes = []
                version.restype = ctypes.c_uint32
                if version() != _ABI_VERSION:
                    continue
                function = library.narwhal_pure_core_grid_snap_3d
                function.argtypes = [
                    _DoubleP, _DoubleP, _DoubleP, _DoubleP, _DoubleP,
                    ctypes.c_double, _DoubleP,
                ]
                function.restype = ctypes.c_int32
            except (AttributeError, OSError):
                continue
            _gs3_binding = function
            return function
        return None


def _fixed_vec3(values):
    """Marshal exactly three values without performing geometry computation."""
    try:
        values = tuple(values)
        if len(values) != 3:
            return None
        return (ctypes.c_double * 3)(*(float(value) for value in values))
    except (TypeError, ValueError, OverflowError):
        return None


def grid_snap(point, origin, x_axis, y_axis, z_axis, spacing):
    """Return the Rust-computed snapped world point, or ``None``.

    OURS: because retained reference help does not specify exact half-spacing ties, the Rust
    contract rounds them symmetrically away from zero.
    """
    global _native_gridsnap_calls
    function = _gridsnap_binding()
    if function is None:
        return None
    arrays = tuple(_fixed_vec3(values) for values in
                   (point, origin, x_axis, y_axis, z_axis))
    if any(values is None for values in arrays):
        return None
    try:
        spacing = float(spacing)
        output = (ctypes.c_double * 3)()
        code = function(*arrays, spacing, output)
    except (ctypes.ArgumentError, TypeError, ValueError, OverflowError, OSError):
        return None
    result = tuple(output)
    if code != 0 or not all(math.isfinite(value) for value in result):
        return None
    _native_gridsnap_calls += 1
    return result


def grid_snap_3d(point, origin, x_axis, y_axis, z_axis, spacing):
    """Return a Rust-snapped U/V/W lattice point, or ``None``."""
    global _native_gridsnap3_calls
    function = _gridsnap3_binding()
    if function is None:
        return None
    arrays = tuple(_fixed_vec3(values) for values in
                   (point, origin, x_axis, y_axis, z_axis))
    if any(values is None for values in arrays):
        return None
    try:
        spacing = float(spacing)
        output = (ctypes.c_double * 3)()
        code = function(*arrays, spacing, output)
    except (ctypes.ArgumentError, TypeError, ValueError, OverflowError, OSError):
        return None
    result = tuple(output)
    if code != 0 or not all(math.isfinite(value) for value in result):
        return None
    _native_gridsnap3_calls += 1
    return result


# Required number/length parser is independent of the older bulk I/O bindings.
_native_numparse_calls = 0


class ParseReply(ctypes.Structure):
    _fields_ = [('code', ctypes.c_int32), ('reserved', ctypes.c_uint32),
                ('value', ctypes.c_double), ('start', ctypes.c_uint32), ('end', ctypes.c_uint32)]


_owned_parse_binding = None
_owned_parse_signature = None


def _required_parse_binding():
    """Mandatory additive parser ABI; never treat a broken override as absent."""
    global _owned_parse_binding, _owned_parse_signature
    configured = os.environ.get(_ENV_PATH)
    signature = configured if configured is not None else '<packaged>'
    if _owned_parse_binding is not None and signature == _owned_parse_signature and configured != '':
        return _owned_parse_binding
    path = Path(configured).expanduser() if configured else _PACKAGED_LIBRARY
    try:
        if configured == '' or not path.is_file():
            raise OSError('native parser library is missing')
        lib = ctypes.CDLL(str(path))
        abi = lib.narwhal_pure_core_parse_abi
        abi.argtypes, abi.restype = [], ctypes.c_uint32
        if abi() != 2:
            raise RuntimeError('number parser ABI 2 required')
        parse = lib.narwhal_pure_core_parse_v2
        parse.argtypes = [ctypes.c_void_p, ctypes.c_size_t, ctypes.c_void_p,
                          ctypes.c_size_t, ctypes.c_uint32, ctypes.c_uint32,
                          ctypes.POINTER(ParseReply), ctypes.c_size_t]
        parse.restype = ctypes.c_uint32
    except (OSError, AttributeError, RuntimeError) as exc:
        raise RuntimeError('Required Rust number parser unavailable; build or reinstall the current pure core') from exc
    _owned_parse_binding, _owned_parse_signature = parse, signature
    return parse


def parse_owned(text, model_unit=None):
    """One native parse, including errors; Python only marshals and formats repr."""
    import math
    import unicodedata
    unicode = {'15.1.0': 151, '16.0.0': 160}.get(unicodedata.unidata_version)
    if unicode is None:
        raise RuntimeError('Unsupported Unicode database for Rust number parsing')
    parse = _required_parse_binding()
    if len(text) > 4096 or (model_unit is not None and len(model_unit) > 4096):
        # Admission bound only; do not allocate an unbounded ABI buffer.
        return None, 'number parser input exceeds 4096 characters'
    encoding = 'utf-32-le' if sys.byteorder == 'little' else 'utf-32-be'
    def buffer(value):
        return (ctypes.c_uint32 * len(value)).from_buffer_copy(value.encode(encoding, 'surrogatepass'))
    text_buffer = buffer(text)
    model_buffer = buffer(model_unit or '')
    # An unwritten reply must never resemble a valid zero-valued success.
    out = ParseReply(code=2147483647)
    rc = parse(text_buffer, len(text), model_buffer, len(model_unit or ''),
               int(model_unit is not None), unicode, ctypes.byref(out), ctypes.sizeof(out))
    if (rc != 0 or out.reserved != 0 or out.code not in (0, -1, -2, -3, -4, -5, -7, -8)
            or not 0 <= out.start <= out.end <= len(text) or not math.isfinite(out.value)
            or (out.code != 0 and out.value != 0.0)
            or (model_unit is None and out.code in (-3, -4, -5))
            or (out.code == 0 and (out.start != 0 or out.end != 0))):
        raise RuntimeError('Invalid Rust number-parser reply; not replayed')
    global _native_numparse_calls
    _native_numparse_calls += 1
    if out.code == 0:
        return out.value, None
    if out.code == -1:
        return None, 'no spaces are permitted in a number'
    if out.code == -5:
        return None, 'unknown model unit: %r' % (model_unit,)
    if out.code == -7:
        return None, 'number parser input exceeds 4096 characters'
    label = {-2: 'not a number', -3: 'not a length', -4: 'unknown unit suffix',
             -8: 'number outside finite range'}[out.code]
    return None, '%s: %r' % (label, text[out.start:out.end])


# macro tokenizer (Q106-12): the state globals are ``_m_*`` -- distinct from the
# ``_macro_binding`` resolver (a resolver/global name collision trap).
_m_signature: str | None = None
_m_binding: Any = None  # (size_fn, encode_fn) or None
_native_macro_calls = 0

# Join-chain solver (Q117-06): the state globals are ``_jc_*`` -- distinct from the
# ``_joinchain_binding`` resolver (the same collision trap) and from every other
# route's slots.
_jc_signature: str | None = None
_jc_binding: Any = None  # narwhal_pure_core_joinchain or None
_native_joinchain_calls = 0


def _macro_binding():
    """Resolve the required native macro ABI, or None for explicit host refusal."""
    global _m_signature, _m_binding
    explicit = os.environ.get(_ENV_PATH)
    signature = explicit or "<packaged>"
    if _m_signature == signature:
        return _m_binding
    with _lock:
        if _m_signature == signature:
            return _m_binding
        _m_signature = signature
        _m_binding = None
        candidates = ((Path(explicit).expanduser(),) if explicit
                      else (_PACKAGED_LIBRARY,))
        for path in candidates:
            if not path.is_file():
                continue
            try:
                library = ctypes.CDLL(str(path))
                version = library.narwhal_pure_core_abi_version
                version.argtypes = []
                version.restype = ctypes.c_uint32
                if version() != _ABI_VERSION:
                    continue
                size = library.narwhal_pure_core_macro_size
                size.argtypes = [ctypes.c_char_p, ctypes.c_size_t, ctypes.c_ubyte]
                size.restype = ctypes.c_int64
                enc = library.narwhal_pure_core_macro_encode
                enc.argtypes = [
                    ctypes.c_char_p, ctypes.c_size_t, ctypes.c_ubyte,
                    _ByteP, ctypes.c_size_t,
                ]
                enc.restype = ctypes.c_int32
            except (AttributeError, OSError):
                continue
            _m_binding = (size, enc)
            return _m_binding
        return None


def _native_macro(text, lossless):
    """Return checked native JSON or None; the host refuses, never reparses."""
    global _native_macro_calls
    binding = _macro_binding()
    if binding is None:
        return None
    size_fn, enc_fn = binding
    text_input = _bounded_utf8(text)
    if text_input is None:
        return None
    tarr, tn = text_input
    flag = 1 if lossless else 0
    try:
        nbytes = size_fn(tarr, tn, flag)
        derived = 1024 + 64 * tn
        if not _size_is_bounded(nbytes, derived, _MAX_STRUCTURED_OUTPUT_BYTES):
            return None
        buf = (ctypes.c_ubyte * nbytes)()
        rc = enc_fn(tarr, tn, flag, buf, nbytes)
        if rc != 0:
            return None
        out = bytes(buf)
    except Exception:  # noqa: BLE001 -- host turns refusal into an explicit error
        return None
    if not _valid_macro_json(out, bool(lossless)):
        return None
    _native_macro_calls += 1
    return out


# ---------------------------------------------------------------------------
# Join-chain solver (Q117-06): indexed Rust chaining, the packed one-call ABI
# that replaces the Python solver's Theta(N^2) "scan every segment" loop.
# ---------------------------------------------------------------------------
def _joinchain_binding():
    """Return the ``narwhal_pure_core_joinchain`` ctypes handle, or ``None``.

    Resolved as OPTIONAL (``None`` when absent) so a library built before the
    joinchain export keeps the complete, unchanged Python solver. The state
    globals are ``_jc_*`` -- distinct from this resolver's name.
    """
    global _jc_signature, _jc_binding
    explicit = os.environ.get(_ENV_PATH)
    signature = explicit or "<packaged>"
    if _jc_signature == signature:
        return _jc_binding
    with _lock:
        if _jc_signature == signature:
            return _jc_binding
        _jc_signature = signature
        _jc_binding = None
        candidates = ((Path(explicit).expanduser(),) if explicit
                      else (_PACKAGED_LIBRARY,))
        for path in candidates:
            if not path.is_file():
                continue
            try:
                library = ctypes.CDLL(str(path))
                version = library.narwhal_pure_core_abi_version
                version.argtypes = []
                version.restype = ctypes.c_uint32
                if version() != _ABI_VERSION:
                    continue
                fn = library.narwhal_pure_core_joinchain
                _i64p = ctypes.POINTER(ctypes.c_int64)
                _f64p = _DoubleP
                _u8p = ctypes.POINTER(ctypes.c_uint8)
                fn.argtypes = [
                    ctypes.c_int64,            # n_segments
                    _f64p, _f64p,             # starts, ends
                    ctypes.c_double,          # tol
                    _i64p, _i64p, _u8p,       # chain_off, chain_len, chain_closed
                    _f64p, _f64p, _f64p,      # chain_sx/sy/sz
                    _f64p, _f64p, _f64p,      # chain_ex/ey/ez
                    _i64p, _u8p,              # member_seg, member_rev
                    _i64p, _i64p,             # out_n_chains, out_n_members
                ]
                fn.restype = ctypes.c_int32
            except (AttributeError, OSError):
                continue
            _jc_binding = fn
            return _jc_binding
        return None


def _valid_joinchain_packed(n, n_chains, n_members, chain_off, chain_len,
                            chain_closed, chain_ends, member_seg,
                            member_rev) -> bool:
    """Strictly validate a packed Join-chain output before counting it success.

    The contract the Rust publisher guarantees and the converter relies on:
    exactly ``n`` members (they partition the ``n`` segments), ``n_chains``
    chains each with non-negative length summing to ``n_members`` (the
    complete-partition invariant), ``chain_off`` strictly non-decreasing and
    within range, closed flags restricted to 0/1, and every ``member_seg`` a
    finite segment index in ``[0, n)``.
    """
    if (not isinstance(n, int) or not isinstance(n_chains, int)
            or not isinstance(n_members, int)
            or n < 0 or n_chains < 0 or n_members < 0):
        return False
    if n_members != n:
        return False
    if (n_chains > len(chain_off) or n_chains > len(chain_len)
            or n_chains > len(chain_closed)):
        return False
    if n_chains == 0:
        return n_members == 0
    if n_members == 0:
        return False
    expected_off = 0
    for k in range(n_chains):
        off = chain_off[k]
        ln = chain_len[k]
        if (not isinstance(off, int) or not isinstance(ln, int)
                or off != expected_off or ln <= 0 or off + ln > n_members):
            return False
        if chain_closed[k] not in (0, 1):
            return False
        expected_off += ln
    if expected_off != n_members or len(chain_ends) != 6:
        return False
    if any(len(axis) < n_chains for axis in chain_ends):
        return False
    if any(not math.isfinite(axis[k])
           for axis in chain_ends for k in range(n_chains)):
        return False
    seen = set()
    for i in range(n_members):
        seg = member_seg[i]
        if (not isinstance(seg, int) or seg < 0 or seg >= n
                or seg in seen or member_rev[i] not in (0, 1)):
            return False
        seen.add(seg)
    return len(seen) == n


def _native_joinchain(starts, ends, tol):
    """Return checked native chain buffers or None for explicit host refusal.

    The required host never replays a Python solver; all nonempty supported
    inputs cross this ABI. Empty collections verify binding in the host.
    """
    global _native_joinchain_calls
    fn = _joinchain_binding()
    if fn is None:
        return None  # library predates the joinchain export
    n = len(starts) // 3
    if len(starts) != len(ends) or not (len(starts) % 3 == 0) or n == 0:
        return None
    if n > 1_000_000:
        return None  # host reports the explicit one-million-segment bound
    cap = n
    starts_arr = array.array("d", [0.0]) * (3 * n)
    ends_arr = array.array("d", [0.0]) * (3 * n)
    chain_off = array.array("q", [0]) * cap
    chain_len = array.array("q", [0]) * cap
    chain_closed = array.array("b", [0]) * cap
    chain_sx = array.array("d", [0.0]) * cap
    chain_sy = array.array("d", [0.0]) * cap
    chain_sz = array.array("d", [0.0]) * cap
    chain_ex = array.array("d", [0.0]) * cap
    chain_ey = array.array("d", [0.0]) * cap
    chain_ez = array.array("d", [0.0]) * cap
    member_seg = array.array("q", [0]) * cap
    member_rev = array.array("b", [0]) * cap
    out_n_chains = ctypes.c_int64(0)
    out_n_members = ctypes.c_int64(0)
    f64_arr = ctypes.c_double * (3 * n)
    i64_arr = ctypes.c_int64 * cap
    u8_arr = ctypes.c_uint8 * cap
    try:
        starts_view = f64_arr.from_buffer(starts_arr)
        ends_view = f64_arr.from_buffer(ends_arr)
        # Copy the caller's endpoint coordinates into the arrays we pass.
        for i, v in enumerate(starts):
            starts_arr[i] = v
        for i, v in enumerate(ends):
            ends_arr[i] = v
        rc = fn(
            n,
            starts_view, ends_view,
            float(tol),
            i64_arr.from_buffer(chain_off),
            i64_arr.from_buffer(chain_len),
            u8_arr.from_buffer(chain_closed),
            (ctypes.c_double * cap).from_buffer(chain_sx),
            (ctypes.c_double * cap).from_buffer(chain_sy),
            (ctypes.c_double * cap).from_buffer(chain_sz),
            (ctypes.c_double * cap).from_buffer(chain_ex),
            (ctypes.c_double * cap).from_buffer(chain_ey),
            (ctypes.c_double * cap).from_buffer(chain_ez),
            i64_arr.from_buffer(member_seg),
            u8_arr.from_buffer(member_rev),
            ctypes.byref(out_n_chains), ctypes.byref(out_n_members),
        )
    except Exception:  # noqa: BLE001 -- None: joinchain.py raises by name
        return None
    if rc != 0:
        return None
    n_chains = out_n_chains.value
    n_members = out_n_members.value
    chain_ends = (chain_sx, chain_sy, chain_sz, chain_ex, chain_ey, chain_ez)
    if not _valid_joinchain_packed(n, n_chains, n_members, chain_off, chain_len,
                                   chain_closed, chain_ends, member_seg,
                                   member_rev):
        return None
    # A fully successful native call: record the route activation so a
    # production caller that silently forces the Python path is detectable.
    _native_joinchain_calls += 1
    return (n, chain_off, chain_len, chain_closed, chain_ends,
            member_seg, member_rev, n_chains, n_members)


def _pack_obj_unchecked(meshes):
    """Pack *meshes* into the native OBJ layout (one contiguous array per
    parameter), in the exact layout the encoder reads. Returns a dict of the
    packed views + counts, or ``None`` when the input is over the adapter caps
    or not a valid mesh list. The raw arrays are kept alive by the returned
    ``raw`` tuple for the duration of the FFI call.
    """
    try:
        meshes = list(meshes)
    except Exception:  # noqa: BLE001 -- None: native_obj.encode_obj raises by name
        return None
    mesh_count = len(meshes)
    if mesh_count > _MAX_OBJ_MESHES:
        return None
    total_v = total_faces = total_face_idx = total_name_bytes = 0
    for name, vertices, faces in meshes:
        nv = len(vertices)
        nf = len(faces)
        total_v += nv
        total_faces += nf
        total_name_bytes += len(str(name).encode("latin-1"))
        for face in faces:
            total_face_idx += len(face)
        if (total_v > _MAX_OBJ_VERTICES or total_faces > _MAX_OBJ_FACES
                or total_face_idx > _MAX_OBJ_FACE_INDICES
                or total_name_bytes > _MAX_NAME_BYTES):
            return None
    # One contiguous array per native parameter (native byte order == the Rust
    # target). ``array`` packs at C speed; ``from_buffer`` exposes each as a
    # contiguous typed ctypes view over the same memory.
    vert_buf = array.array("d")
    names_concat = bytearray()
    name_lens = array.array("q")   # i64, per mesh
    vcounts = array.array("q")     # i64, per mesh
    fcounts = array.array("q")     # i64, per mesh
    face_arity = array.array("q")  # i64, per face
    face_idx = array.array("i")    # i32, flat local indices
    vext = vert_buf.extend
    for name, vertices, faces in meshes:
        name_b = str(name).encode("latin-1")
        names_concat.extend(name_b)
        name_lens.append(len(name_b))
        vcounts.append(len(vertices))
        fcounts.append(len(faces))
        for x, y, z in vertices:
            vext((x, y, z))
        for face in faces:
            face_arity.append(len(face))
            face_idx.extend(face)
    packed_total_v = len(vert_buf) // 3
    if (packed_total_v != total_v or len(face_arity) != total_faces
            or len(face_idx) != total_face_idx):
        return None
    views = (
        (ctypes.c_double * len(vert_buf)).from_buffer(vert_buf),
        (ctypes.c_ubyte * len(names_concat)).from_buffer(names_concat),
        (ctypes.c_int64 * len(name_lens)).from_buffer(name_lens),
        (ctypes.c_int64 * len(vcounts)).from_buffer(vcounts),
        (ctypes.c_int64 * len(fcounts)).from_buffer(fcounts),
        (ctypes.c_int64 * len(face_arity)).from_buffer(face_arity),
        (ctypes.c_int32 * len(face_idx)).from_buffer(face_idx),
    )
    return {
        "views": views,
        "raw": (vert_buf, names_concat, name_lens, vcounts, fcounts,
                face_arity, face_idx),
        "packed_total_v": packed_total_v,
        "total_name_bytes": total_name_bytes,
        "total_v": total_v,
        "total_faces": total_faces,
        "total_face_idx": total_face_idx,
        "mesh_count": mesh_count,
    }


def _decode_obj_raw(data: bytes) -> Optional[bytes]:
    """Run the checked native OBJ decoder and return its packed bytes."""
    binding = _binding()
    if binding is None:
        return None
    (dec_size_fn, dec_fn, _path) = binding
    if dec_size_fn is None or dec_fn is None:
        return None
    byte_input = _byte_input(data)
    if byte_input is None:
        return None
    _owned, dbuf, n = byte_input
    try:
        size = dec_size_fn(dbuf, n)
        if not _size_is_bounded(size, 1024 * 1024 + 8 * n):
            return None
        cbuf = (ctypes.c_ubyte * size)()
        if dec_fn(dbuf, n, cbuf, size) != 0:
            return None
        return bytes(cbuf)
    except Exception:  # noqa: BLE001 -- None: obj_reader.read_obj refuses by name
        return None


def decode_obj(data: bytes, file_base: str = None) -> Optional[tuple]:
    """Decode a complete OBJ file's bytes into ``(meshes, ignored)``, or ``None``.

    ``meshes`` is a list of ``(name, vertices, faces)`` in the exact shape
    ``obj_reader.read_obj`` returns (empty mesh names fall back to
    *file_base*; vertices are 3-tuples of floats; faces are tuples of 0-based
    ints, kept at the file's polygon degree). ``ignored`` is a
    ``{kind: count}`` dict of the non-geometry commands the file carried.

    ``None`` means the native decode could not answer -- the library is
    unavailable, it predates the OBJ decode exports, the ABI is wrong, the
    file is rejected (a ``v`` with too few coordinates, a face index that does
    not resolve to a real vertex, or a non-integer face token), or the packed
    output is malformed. A non-``None`` return is struct-identical to the
    Python reader's output for the same file.

    The work is split into the phases the task reports separately: the Rust
    size query (the exact packed length, or an error), the Rust decode (into
    the caller-owned buffer), the output copy to ``bytes``, and the parse of
    the self-describing packed buffer into ``(meshes, ignored)``.
    """
    global _native_decode_obj_calls
    raw = _decode_obj_raw(data)
    if raw is None:
        return None
    try:
        meshes, ignored = _parse_obj_packed(raw, file_base)
    except Exception:  # noqa: BLE001 -- malformed output: obj_reader refuses by name
        return None
    # A fully successful native decode: record the route activation so a
    # production caller that silently forces the Python path is detectable.
    _native_decode_obj_calls += 1
    return (meshes, ignored)


def _parse_obj_packed(raw: bytes, file_base: str = None) -> tuple:
    """Parse and fully validate one native OBJ packed result.

    Counts are independently bounded, vertex-coordinate counts are divisible by
    three, face arities are at least three, every local index is in range, the
    reserved header bytes are zero, and all offsets consume the buffer exactly.
    """
    if not isinstance(raw, bytes) or len(raw) < 24 or len(raw) > _MAX_NATIVE_OUTPUT_BYTES:
        raise ValueError("OBJ packed buffer has an invalid length")
    magic, version, mesh_count, ignored_count = struct.unpack_from("<IIII", raw, 0)
    if magic != 0x33445741 or version != 1 or raw[16:24] != b"\0" * 8:
        raise ValueError("bad OBJ magic/version/reserved header")
    if mesh_count > _MAX_OBJ_MESHES or ignored_count > _MAX_OBJ_MESHES:
        raise ValueError("OBJ packed buffer has too many records")
    o = 24

    def _read_i64(count: int) -> tuple:
        nonlocal o
        if count < 0 or count > (len(raw) - o) // 8:
            raise ValueError("OBJ packed buffer overruns (i64 run)")
        vals = struct.unpack_from("<%dq" % count, raw, o) if count else ()
        o += count * 8
        return vals

    def _read_f64(count: int) -> tuple:
        nonlocal o
        if count < 0 or count > (len(raw) - o) // 8:
            raise ValueError("OBJ packed buffer overruns (f64 run)")
        vals = struct.unpack_from("<%dd" % count, raw, o) if count else ()
        o += count * 8
        return vals

    def _read_run(lengths) -> list:
        nonlocal o
        if any(length < 0 for length in lengths):
            raise ValueError("OBJ packed buffer has a negative name length")
        total = sum(lengths)
        if total > len(raw) - o:
            raise ValueError("OBJ packed buffer overruns (name run)")
        out = []
        for length in lengths:
            out.append(raw[o:o + length])
            o += length
        return out

    name_lens = _read_i64(mesh_count)
    names = _read_run(name_lens)
    vcounts = _read_i64(mesh_count)
    fcounts = _read_i64(mesh_count)
    if (any(count < 0 or count % 3 for count in vcounts)
            or sum(vcounts) // 3 > _MAX_OBJ_VERTICES):
        raise ValueError("OBJ packed vertex counts are invalid")
    if any(count < 0 for count in fcounts) or sum(fcounts) > _MAX_OBJ_FACES:
        raise ValueError("OBJ packed face counts are invalid")
    total_faces = sum(fcounts)
    face_arity = _read_i64(total_faces)
    if (any(arity < 3 for arity in face_arity)
            or sum(face_arity) > _MAX_OBJ_FACE_INDICES):
        raise ValueError("OBJ packed face arities are invalid")
    total_coords = sum(vcounts)
    total_indices = sum(face_arity)
    verts = _read_f64(total_coords)
    face_idx = _read_i64(total_indices)
    ignored_lens = _read_i64(ignored_count)
    ign_names = _read_run(ignored_lens)
    ignored_counts = _read_i64(ignored_count)
    if any(count < 0 for count in ignored_counts):
        raise ValueError("OBJ packed ignored counts are negative")
    if o != len(raw):
        raise ValueError("OBJ packed buffer has %d trailing bytes" % (len(raw) - o))

    meshes = []
    v_off = f_off = face_no = 0
    for m in range(mesh_count):
        name = names[m].decode("latin-1") or (file_base or "")
        coordinate_count = vcounts[m]
        vertex_count = coordinate_count // 3
        vertices = [tuple(verts[v_off + i:v_off + i + 3])
                    for i in range(0, coordinate_count, 3)]
        v_off += coordinate_count
        faces = []
        for _ in range(fcounts[m]):
            arity = face_arity[face_no]
            face_no += 1
            end = f_off + arity
            if any(face_idx[index] < 0 or face_idx[index] >= vertex_count
                   for index in range(f_off, end)):
                raise ValueError("OBJ packed face index is out of local range")
            faces.append(tuple(face_idx[f_off:end]))
            f_off = end
        meshes.append((name, vertices, faces))
    if (v_off != len(verts) or f_off != len(face_idx)
            or face_no != len(face_arity)):
        raise ValueError("OBJ packed offsets do not match declared counts")

    ignored = {ign_names[i].decode("latin-1"): ignored_counts[i]
               for i in range(ignored_count)}
    return meshes, ignored


def _reset_for_tests() -> None:
    """Forget discovery state so tests can re-point ``NARWHAL_PURE_CORE``."""
    global _signature, _native_binding, _status
    global _native_decode_obj_calls
    global _owned_parse_signature, _owned_parse_binding, _native_numparse_calls
    global _m_signature, _m_binding, _native_macro_calls
    global _jc_signature, _jc_binding, _native_joinchain_calls
    global _gs_signature, _gs_binding, _native_gridsnap_calls
    global _gs3_signature, _gs3_binding, _native_gridsnap3_calls
    global _weld_signature, _weld_binding, _native_weld_calls, _pure_sig
    global _cbb_signature, _cbb_binding, _native_curve_bbox_calls
    global _incsave_signature, _incsave_binding
    with _lock:
        _signature = None
        _native_binding = None
        _status = "not checked"
        _native_decode_obj_calls = 0
        _gs_signature = None
        _gs_binding = None
        _native_gridsnap_calls = 0
        _gs3_signature = None
        _gs3_binding = None
        _native_gridsnap3_calls = 0
        _owned_parse_signature = None
        _owned_parse_binding = None
        _native_numparse_calls = 0
        _m_signature = None
        _m_binding = None
        _native_macro_calls = 0
        _jc_signature = None
        _jc_binding = None
        _native_joinchain_calls = 0
        _weld_signature = None
        _weld_binding = None
        _native_weld_calls = 0
        _pure_sig = None
        _pure_exports.clear()
        _cbb_signature = None
        _cbb_binding = None
        _native_curve_bbox_calls = 0
        _incsave_signature = None
        _incsave_binding = None
        _cached_macro_json.cache_clear()
        _cached_macro_plan_json.cache_clear()


class NativePureError(RuntimeError):
    """Required native pure-core binding is missing, stale, or violated its protocol."""


_CBB_SENTINEL_BITS = 0x7FF8000000000017
_CBB_SENTINEL = ctypes.c_double.from_buffer_copy(
    _CBB_SENTINEL_BITS.to_bytes(8, sys.byteorder)
).value
_cbb_signature: str | None = None
_cbb_binding: Any = None
_native_curve_bbox_calls = 0


def _curve_bbox_binding():
    """Return the required ABI-1 tight NURBS curve bounding-box export."""
    global _cbb_signature, _cbb_binding
    explicit = os.environ.get(_ENV_PATH)
    signature = explicit or "<packaged>"
    if _cbb_signature == signature and _cbb_binding is not None:
        return _cbb_binding
    path = Path(explicit).expanduser() if explicit else _PACKAGED_LIBRARY
    with _lock:
        if _cbb_signature == signature and _cbb_binding is not None:
            return _cbb_binding
        try:
            library = ctypes.CDLL(str(path))
            version = library.narwhal_pure_core_abi_version
            version.argtypes = []
            version.restype = ctypes.c_uint32
            if version() != _ABI_VERSION:
                raise NativePureError(f"native pure-core ABI mismatch: {path}")
            fn = library.narwhal_pure_core_bounding_box_nurbs_curve_v1
            fn.argtypes = [
                ctypes.c_size_t, _DoubleP, ctypes.c_size_t,
                _DoubleP, ctypes.c_size_t, ctypes.c_ubyte,
                _DoubleP, ctypes.c_size_t,
            ]
            fn.restype = ctypes.c_int32
        except (AttributeError, OSError) as exc:
            raise NativePureError(
                f"required pure-core curve bounding-box library missing or stale: {path}: {exc}"
            ) from exc
        _cbb_signature = signature
        _cbb_binding = fn
        return fn


def curve_bounding_box(order: int, knots, cvs, rational: bool):
    """Tight ``((min_x, min_y, min_z), (max_x, max_y, max_z))`` of a NURBS curve in Rust.

    ``knots`` is the openNURBS knot sequence (``cv_count + order - 2`` values) and ``cvs``
    is the flat homogeneous ``[x*w, y*w, z*w, w, ...]`` sequence. Required native route with
    no Python fallback.
    """
    global _native_curve_bbox_calls
    fn = _curve_bbox_binding()
    k_buf = knots if isinstance(knots, array.array) and knots.typecode == "d" else array.array("d", knots)
    c_buf = cvs if isinstance(cvs, array.array) and cvs.typecode == "d" else array.array("d", cvs)
    if len(c_buf) % 4 != 0:
        raise ValueError("curve control points must be a flat sequence of 4-tuples (x*w, y*w, z*w, w)")
    cv_count = len(c_buf) // 4
    out = array.array("d", [_CBB_SENTINEL]) * 6
    k_view = (ctypes.c_double * len(k_buf)).from_buffer(k_buf) if k_buf else None
    c_view = (ctypes.c_double * len(c_buf)).from_buffer(c_buf) if c_buf else None
    out_view = (ctypes.c_double * 6).from_buffer(out)
    try:
        code = fn(int(order), k_view, len(k_buf), c_view, cv_count, 1 if rational else 0, out_view, 6)
    except (ctypes.ArgumentError, OSError, TypeError, ValueError, OverflowError) as exc:
        raise NativePureError(f"curve bounding-box native ABI call failed: {exc}") from exc
    if code != 0:
        if any(ctypes.c_uint64.from_buffer_copy(ctypes.c_double(v)).value != _CBB_SENTINEL_BITS for v in out):
            raise NativePureError("curve bounding-box native error wrote output buffer")
        if code == -2:
            raise ValueError("invalid NURBS curve data for tight bounding box")
        raise NativePureError(f"curve bounding-box native protocol failure ({code})")
    if not all(math.isfinite(v) for v in out):
        raise NativePureError("curve bounding-box native returned non-finite output")
    _native_curve_bbox_calls += 1
    return (out[0], out[1], out[2]), (out[3], out[4], out[5])


def remove_join_cv(order, knots, cvs, joint):
    """Marshal exact degree-elevated SDK data to the required Rust joint policy.

    None explicitly declines: callers must not substitute a Python reshape engine.
    """
    binding = _binding()
    if binding is None or len(cvs) < 8 or len(cvs) > 4 * 65_536 or len(knots) > 65_567:
        return None
    try:
        fn = ctypes.CDLL(str(binding[2])).narwhal_pure_core_remove_join_cv_v1
        fn.argtypes = [_DoubleP, ctypes.c_size_t, _DoubleP, ctypes.c_size_t,
                       ctypes.c_size_t, ctypes.c_size_t, _DoubleP, ctypes.c_size_t,
                       _DoubleP, ctypes.c_size_t]
        fn.restype = ctypes.c_int32
        c, k = array.array('d', cvs), array.array('d', knots)
        out_c = array.array('d', [0.0]) * (len(c)-4)
        out_k = array.array('d', [0.0]) * (len(k)-1)
        view = lambda a: (ctypes.c_double * len(a)).from_buffer(a)
        code = fn(view(c), len(c), view(k), len(k), int(order)-1, int(joint),
                  view(out_c), len(out_c), view(out_k), len(out_k))
        return (out_k, out_c) if code == 0 else None
    except (AttributeError, OSError, TypeError, ValueError, OverflowError):
        return None


_weld_signature: str | None = None
_weld_binding: Any = None
_native_weld_calls = 0
_pure_sig: str | None = None
_pure_exports: dict[str, Any] = {}


def _pure_fn(sym: str, argtypes, label: str):
    global _pure_sig
    cfg = os.environ.get(_ENV_PATH)
    sig = cfg if cfg is not None else "<packaged>"
    if sig == _pure_sig and cfg != "" and sym in _pure_exports:
        return _pure_exports[sym]
    with _lock:
        if sig != _pure_sig or cfg == "":
            _pure_exports.clear()
            _pure_sig = sig
        elif sym in _pure_exports:
            return _pure_exports[sym]
        path = Path(cfg).expanduser() if cfg else _PACKAGED_LIBRARY
        try:
            if cfg == "" or not path.is_file():
                raise OSError("native pure-core library is missing")
            lib = ctypes.CDLL(str(path))
            v = lib.narwhal_pure_core_abi_version
            v.argtypes, v.restype = [], ctypes.c_uint32
            if v() != _ABI_VERSION:
                raise RuntimeError("pure-core ABI 1 required")
            fn = getattr(lib, sym)
            fn.argtypes, fn.restype = argtypes, ctypes.c_int32
        except (OSError, AttributeError, RuntimeError) as exc:
            raise RuntimeError(f"Required Rust {label} unavailable; build or reinstall the current pure core") from exc
        _pure_exports[sym] = fn
        return fn


def _required_weld_binding():
    """Resolve the required native mesh-weld export; raise if unavailable."""
    global _weld_signature, _weld_binding
    configured = os.environ.get(_ENV_PATH)
    signature = configured if configured is not None else "<packaged>"
    if _weld_binding is not None and signature == _weld_signature and configured != "":
        return _weld_binding
    with _lock:
        if _weld_binding is not None and signature == _weld_signature and configured != "":
            return _weld_binding
        path = Path(configured).expanduser() if configured else _PACKAGED_LIBRARY
        try:
            if configured == "" or not path.is_file():
                raise OSError("native pure-core library is missing")
            lib = ctypes.CDLL(str(path))
            version = lib.narwhal_pure_core_abi_version
            version.argtypes, version.restype = [], ctypes.c_uint32
            if version() != _ABI_VERSION:
                raise RuntimeError("pure-core ABI 1 required")
            fn = lib.narwhal_pure_core_weld_mesh_v1
            fn.argtypes = [
                _DoubleP, ctypes.c_size_t, _UInt32P, ctypes.c_size_t, ctypes.c_double,
                _DoubleP, ctypes.c_size_t, _UInt32P, ctypes.c_size_t, _UInt32P, ctypes.c_size_t,
                _SizeP, _SizeP,
            ]
            fn.restype = ctypes.c_int32
            fn_edges = lib.narwhal_pure_core_weld_mesh_edges_v1
            fn_edges.argtypes = [
                _DoubleP, ctypes.c_size_t, _UInt32P, ctypes.c_size_t, _UInt32P, ctypes.c_size_t,
                ctypes.c_double,
                _DoubleP, ctypes.c_size_t, _UInt32P, ctypes.c_size_t, _UInt32P, ctypes.c_size_t,
                _SizeP, _SizeP, _SizeP,
            ]
            fn_edges.restype = ctypes.c_int32
        except (OSError, AttributeError, RuntimeError) as exc:
            raise RuntimeError(
                "Required Rust mesh weld unavailable; build or reinstall the current pure core"
            ) from exc
        _weld_binding, _weld_signature = (fn, fn_edges), signature
        return _weld_binding


def _pack_weld(data, width: int, fmt: str, ctype: Any, label: str):
    """Marshal a 1D/2D numeric buffer or iterable of fixed-width rows to a ctypes buffer."""
    try:
        mv = memoryview(data)
    except TypeError:
        mv = None
    if mv is not None:
        if mv.format in ("B", "b", "c", "?") or mv.ndim not in (1, 2):
            raise ValueError(f"{label}: unsupported buffer")
        if (mv.shape[1] != width) if mv.ndim == 2 else (mv.shape[0] % width != 0):
            raise ValueError(f"{label}: expected width {width}")
        count = mv.shape[0] if mv.ndim == 2 else mv.shape[0] // width
        if count == 0:
            return None, 0, None
        fmts = ("d",) if fmt == "d" else ("I", "L")
        if mv.c_contiguous and mv.itemsize == ctypes.sizeof(ctype) and mv.format in fmts:
            flat = mv.cast("B").cast(fmt)
            buf = flat if not mv.readonly else array.array(fmt, flat)
            return (ctype * len(buf)).from_buffer(buf), count, (data, buf)
        try:
            vals = mv.tolist()
        except NotImplementedError:
            vals = data
        arr = array.array(fmt, vals if mv.ndim == 1 else itertools.chain.from_iterable(vals))
        return (ctype * len(arr)).from_buffer(arr), count, arr
    seq = data if isinstance(data, (list, tuple)) else list(data)
    if not seq:
        return None, 0, None
    arr = array.array(fmt, itertools.chain.from_iterable(seq))
    if len(arr) != len(seq) * width or any(len(r) != width for r in seq):
        raise ValueError(f"{label}: each item must have {width} elements")
    return (ctype * len(arr)).from_buffer(arr), len(seq), arr


def _weld_buffers(verts, tris, tol: float, *, edges=None, remap: bool = False):
    """Run Rust mesh welding and return compacted flat 1D ``memoryview``s."""
    global _native_weld_calls
    fn, fn_edges = _required_weld_binding()
    pv, nv, _kv = _pack_weld(verts, 3, "d", ctypes.c_double, "weld(verts)")
    pt, nt, _kt = _pack_weld(tris, 3, "I", ctypes.c_uint32, "weld(tris)")
    pe, ne, _ke = (None, 0, None) if edges is None else _pack_weld(edges, 2, "I", ctypes.c_uint32, "weld(edges)")
    ov = array.array("d", [0.0]) * (nv * 3) if nv else array.array("d")
    ot = array.array("I", [0]) * (nt * 3) if nt else array.array("I")
    ox = array.array("I", [0]) * (nv if remap else ne * 2) if (nv if remap else ne) else array.array("I")
    onv, ont, one = ctypes.c_size_t(0), ctypes.c_size_t(0), ctypes.c_size_t(0)
    pov = (ctypes.c_double * len(ov)).from_buffer(ov) if nv else None
    pot = (ctypes.c_uint32 * len(ot)).from_buffer(ot) if nt else None
    pox = (ctypes.c_uint32 * len(ox)).from_buffer(ox) if ox else None
    rc = (fn(pv, nv, pt, nt, float(tol), pov, len(ov), pot, len(ot), pox, len(ox),
             ctypes.byref(onv), ctypes.byref(ont))
          if remap else
          fn_edges(pv, nv, pt, nt, pe, ne, float(tol), pov, len(ov), pot, len(ot), pox, len(ox),
                   ctypes.byref(onv), ctypes.byref(ont), ctypes.byref(one)))
    del pov, pot, pox
    if rc != 0:
        raise ValueError(f"native weld failed (code={rc})")
    _native_weld_calls += 1
    del ov[onv.value * 3:], ot[ont.value * 3:]
    if not remap:
        del ox[one.value * 2:]
    res = (memoryview(ov), memoryview(ot))
    return res + (memoryview(ox),) if (remap or edges is not None) else res


def weld_mesh_buffers(verts, tris, tol: float, edges=None):
    """Weld coincident vertices (and optionally edges) in Rust as flat 1D ``memoryview``s."""
    return _weld_buffers(verts, tris, tol, edges=edges)


def weld_with_remap(verts, tris, tol: float):
    """Weld coincident vertices in Rust. Returns ``(out_verts, out_tris, remap)``."""
    v_mv, t_mv, r_mv = _weld_buffers(verts, tris, tol, remap=True)
    v_it, t_it = iter(v_mv), iter(t_mv)
    return list(zip(v_it, v_it, v_it)), list(zip(t_it, t_it, t_it)), r_mv.tolist()


def _arr_ptr(tc, ct, seq):
    buf = array.array(tc, seq)
    return buf, (ct * len(buf)).from_buffer(buf) if buf else None


def _run_nm(sym, argtypes, *args) -> bool:
    out = ctypes.c_ubyte(0)
    rc = _pure_fn(sym, [*argtypes, _ByteP], "non-manifold detector")(*args, ctypes.byref(out))
    if rc != 0:
        raise ValueError(f"{sym} failed (code={rc})")
    return bool(out.value)


def brep_has_non_manifold_edge(trim_faces, trim_edges) -> bool:
    bf, pf = _arr_ptr("I", ctypes.c_uint32, trim_faces)
    be, pe = _arr_ptr("i", ctypes.c_int32, trim_edges)
    if len(bf) != len(be):
        raise ValueError("brep trim length mismatch")
    return _run_nm("narwhal_pure_core_brep_has_non_manifold_edge_v1",
                   [_UInt32P, ctypes.POINTER(ctypes.c_int32), ctypes.c_size_t], pf, pe, len(bf))


def mesh_has_non_manifold_edge(verts, faces, tol: float = 1e-9) -> bool:
    bv, pv = _arr_ptr("d", ctypes.c_double, verts)
    bf, pf = _arr_ptr("I", ctypes.c_uint32, faces)
    if len(bv) % 3 or len(bf) % 4:
        raise ValueError("mesh array length invalid")
    return _run_nm("narwhal_pure_core_mesh_has_non_manifold_edge_v1",
                   [_DoubleP, ctypes.c_size_t, _UInt32P, ctypes.c_size_t, ctypes.c_double],
                   pv, len(bv) // 3, pf, len(bf) // 4, float(tol))


class NativeIncrementalSaveError(RuntimeError):
    """Required native IncrementalSave filename computation failed or is unavailable."""


_incsave_signature: tuple[str, str | None] | None = None
_incsave_binding: Any = None


def _incremental_save_binding():
    global _incsave_signature, _incsave_binding
    explicit = os.environ.get(_ENV_PATH)
    if explicit == "":
        raise NativeIncrementalSaveError("NARWHAL_PURE_CORE is empty; refusing fallback")
    sig = ("env", explicit) if explicit is not None else ("packaged", None)
    if _incsave_signature == sig and _incsave_binding is not None:
        return _incsave_binding
    path = Path(explicit).expanduser() if explicit is not None else _PACKAGED_LIBRARY
    with _lock:
        if _incsave_signature == sig and _incsave_binding is not None:
            return _incsave_binding
        try:
            lib = ctypes.CDLL(str(path))
            ver = lib.narwhal_pure_core_abi_version
            ver.argtypes, ver.restype = [], ctypes.c_uint32
            if ver() != _ABI_VERSION:
                raise NativeIncrementalSaveError(f"IncrementalSave native ABI mismatch: {path}")
            fn = lib.narwhal_pure_core_incremental_save_name_v1
            fn.argtypes = [
                _ByteP, ctypes.c_size_t, _ByteP, ctypes.c_size_t,
                ctypes.c_uint32, _ByteP, ctypes.c_size_t, ctypes.POINTER(ctypes.c_size_t),
            ]
            fn.restype = ctypes.c_int32
        except NativeIncrementalSaveError:
            raise
        except (AttributeError, OSError) as exc:
            raise NativeIncrementalSaveError(
                f"required IncrementalSave native library missing or stale: {path}: {exc}"
            ) from exc
        _incsave_signature, _incsave_binding = sig, (fn, lib)
        return _incsave_binding


def next_incremental_save_name(
    current_name: str, existing_names=(), *, case_insensitive: bool = False
) -> str:
    """Compute the next sequentially-numbered filename via Rust (no Python fallback)."""
    if not isinstance(current_name, str):
        raise NativeIncrementalSaveError("IncrementalSave: filename must be a string")
    fn, _lib = _incremental_save_binding()
    try:
        cur_bytes = current_name.encode("utf-8")
    except UnicodeEncodeError as exc:
        raise NativeIncrementalSaveError("IncrementalSave: invalid UTF-8 in filename") from exc
    cur_raw = _byte_input(cur_bytes, 4096)
    if cur_raw is None:
        raise NativeIncrementalSaveError("IncrementalSave: filename exceeds native length limit")
    parts = []
    for item in existing_names:
        if not isinstance(item, str) or "\0" in item:
            raise NativeIncrementalSaveError("IncrementalSave: invalid sibling filename")
        try:
            parts.append(item.encode("utf-8"))
        except UnicodeEncodeError:
            continue
    ex_raw = _byte_input(b"\0".join(parts), 16 * 1024 * 1024)
    if ex_raw is None:
        raise NativeIncrementalSaveError("IncrementalSave: directory listing exceeds native limit")
    flags = 1 if case_insensitive else 0
    cap = min(max(cur_raw[2] + 32, 256), 8192)
    out_len = ctypes.c_size_t(0)
    for _ in range(2):
        out_buf = (ctypes.c_ubyte * cap)()
        rc = fn(cur_raw[1], cur_raw[2], ex_raw[1], ex_raw[2], flags, out_buf, cap, ctypes.byref(out_len))
        if rc == 0:
            return bytes(out_buf[:out_len.value]).decode("utf-8")
        if rc == 1 and 0 < out_len.value <= 8192:
            cap = out_len.value
            continue
        reasons = {
            -2: "file name has an empty stem",
            -3: "sequence number overflow",
            -4: "no free incremental filename found within 10,000 steps",
            -5: "invalid UTF-8 in filename",
        }
        raise NativeIncrementalSaveError(
            f"IncrementalSave: {reasons.get(rc, f'native computation failed (code {rc})')}"
        )
    raise NativeIncrementalSaveError("IncrementalSave: output buffer sizing failed")


class NativeCurveInputError(NativePureError):
    """The required Rust curve-input rules are missing, stale, or broke their protocol."""


_TEXT = (ctypes.c_char_p, ctypes.c_size_t)
_I64_MAX = (1 << 63) - 1


def _curve_input(name, argtypes, *args):
    """Call one curve-input rule: 0, or the code of its refusal."""
    try:
        code = _pure_fn(f"narwhal_pure_core_curve_input_{name}_v1", argtypes, "curve input")(*args)
    except RuntimeError as exc:
        raise NativeCurveInputError(str(exc)) from exc
    if code < 0:
        raise NativeCurveInputError(f"curve input {name}: native protocol failure ({code})")
    return code


def _text(value):
    """``value`` as UTF-8 and its length; null when it is not text."""
    if not isinstance(value, str):
        return None, 0
    data = value.encode("utf-8", "replace")
    return data, len(data)


def curve_input_reference(form, kind, owner, index):
    """Check a reference: ``form`` 0 object name, 1 stored reference, 2 viewport selection."""
    whole = type(index) is int
    bounded = max(-_I64_MAX, min(index, _I64_MAX)) if whole else 0
    return _curve_input("reference", [ctypes.c_uint32, *_TEXT, *_TEXT, ctypes.c_uint32, ctypes.c_int64],
                        form, *_text(kind), *_text(owner), whole, bounded)


def curve_input_segment(kind, degree, count, vertices, index):
    """``(refusal, (start, end) or None)`` for one segment; see `curve_input.rs`."""
    ends = (ctypes.c_double * 6)(*[math.nan] * 6)
    flat = None if vertices is None else (ctypes.c_double * (3 * count))(*(c for p in vertices for c in p))
    code = _curve_input("segment", [ctypes.c_uint32, ctypes.c_uint32, ctypes.c_size_t, _DoubleP,
                                    ctypes.c_uint64, _DoubleP],
                        kind, degree, count, flat, min(index, _I64_MAX), ends)
    return code, (tuple(ends[:3]), tuple(ends[3:])) if code == 0 and flat is not None else None


def curve_input_edge_owner(has_edges, has_master_key, representation):
    """``(refusal, is a display proxy)`` for an object an edge is picked on."""
    proxy = ctypes.c_uint32()
    code = _curve_input("edge_owner", [ctypes.c_uint32, ctypes.c_uint32, *_TEXT, _UInt32P],
                        has_edges, has_master_key, *_text(representation), ctypes.byref(proxy))
    return code, bool(proxy.value)


def curve_input_edge_source(proxy, source, has_topology):
    """May ``source`` supply the edges? Asked before any topology is read."""
    return _curve_input("edge_source", [ctypes.c_uint32, *_TEXT, ctypes.c_uint32],
                        proxy, *_text(source), has_topology)


def curve_input_edge(proxy, source, ids, index):
    """May edge ``index`` be taken from a topology with these edge ``ids``?"""
    return _curve_input("edge", [ctypes.c_uint32, *_TEXT, ctypes.POINTER(ctypes.c_uint64),
                                 ctypes.c_size_t, ctypes.c_uint64],
                        proxy, *_text(source), (ctypes.c_uint64 * len(ids))(*ids), len(ids),
                        min(index, _I64_MAX))


def curve_input_pick(same_document, current, picked):
    """Is a remembered pick stale? ``current`` is its present fingerprint, None when gone."""
    return _curve_input("pick", [ctypes.c_uint32, *_TEXT, *_TEXT],
                        same_document, *_text(current), *_text(picked))


def _numbered(*groups):
    """The groups as arrays of small numbers that are equal exactly for equal ids."""
    numbers = {}
    return [(ctypes.c_uint32 * len(group))(*(numbers.setdefault(i, len(numbers)) for i in group))
            for group in groups]


def curve_input_observe(accepted, selected, picked, action, batch, refused, restored):
    """``(refusal, order)``: positions in ``accepted``, where its length is the new pick."""
    known, chosen, new = _numbered(accepted, selected, [] if picked is None else [picked])
    order, count = (ctypes.c_uint32 * (len(known) + 1))(), ctypes.c_size_t()
    code = _curve_input("observe", [_UInt32P, ctypes.c_size_t, _UInt32P, ctypes.c_size_t, ctypes.c_int64,
                                    ctypes.c_uint32, ctypes.c_uint32, _UInt32P, _SizeP],
                        known, len(known), chosen, len(chosen), new[0] if len(new) else -1,
                        {"replace": 0, "add": 1}.get(action, 2),
                        bool(batch) | bool(refused) << 1 | bool(restored) << 2, order, ctypes.byref(count))
    return code, order[:count.value]


def curve_input_order(accepted, selected, refused, restored):
    """May the accepted order be used for the present selection?"""
    known, chosen = _numbered(accepted, selected)
    return _curve_input("order", [_UInt32P, ctypes.c_size_t, _UInt32P, ctypes.c_size_t, ctypes.c_uint32],
                        known, len(known), chosen, len(chosen), bool(refused) << 1 | bool(restored) << 2)
