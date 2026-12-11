"""Required exact Rust Rebuild fit; no Python numeric replay."""
from __future__ import annotations

import math
from dataclasses import dataclass
import array
import base64
import ctypes
import os
from pathlib import Path
import sys
import threading

_ENV = "NARWHAL_PURE_CORE"
#: the export's code for a singular system: Python's "use fewer points" refusal
ERR_SINGULAR = -4
#: the export's code for a fit past its unknown bound, refused before allocating
ERR_TOO_LARGE = -5
_SURFACE_NOT_RECOGNISED = 1
_SURFACE_ROOM = 4
_SURFACE_BUF_INIT = 1 << 19
_SURFACE_BUF_LIMIT = 1 << 28
_lock = threading.Lock()
_binding = None
_surface_binding = None
_native_calls = 0
_native_surface_calls = 0

_D = ctypes.POINTER(ctypes.c_double)


def _library_name():
    if sys.platform == "win32":
        return "narwhal_pure_core.dll"
    if sys.platform == "darwin":
        return "libnarwhal_pure_core.dylib"
    return "libnarwhal_pure_core.so"


class NativeRebuildError(RuntimeError):
    """Native fit unavailable, stale, or failed; never replayed in Python."""


@dataclass(frozen=True)
class _Binding:
    signature: tuple[str, str | None]
    library: object
    function: object


def _fit_binding():
    global _binding
    explicit = os.environ.get(_ENV)
    signature = ("env", explicit) if explicit is not None else ("packaged", None)
    binding = _binding
    if binding is not None and binding.signature == signature:
        return binding
    with _lock:
        binding = _binding
        if binding is not None and binding.signature == signature:
            return binding
        path = (str(Path(explicit).expanduser()) if explicit else "") if explicit is not None else str(
            Path(__file__).resolve().parent / "native" / _library_name())
        try:
            lib = ctypes.CDLL(path)
        except OSError as exc:
            raise NativeRebuildError(f"Rebuild native library unavailable: {signature}: {exc}") from exc
        try:
            version = lib.narwhal_pure_core_abi_version
            version.argtypes = []
            version.restype = ctypes.c_uint32
            if version() != 1:
                raise NativeRebuildError("Rebuild native library stale: requires core ABI 1")
            fn = lib.narwhal_pure_core_rebuild_fit
        except AttributeError as exc:
            raise NativeRebuildError("Rebuild native library stale: missing ABI or fit symbol") from exc
        fn.argtypes = [_D, _D, ctypes.c_size_t, ctypes.c_size_t, ctypes.c_size_t,
                       ctypes.c_ubyte, ctypes.c_ubyte, _D, _D, _D,
                       ctypes.POINTER(ctypes.c_size_t)]
        fn.restype = ctypes.c_int32
        _binding = _Binding(signature, lib, fn)
        return _binding


def available():
    """Introspection only; production fit always requires the binding and raises."""
    try:
        _fit_binding()
        return True
    except NativeRebuildError:
        return False


def _xyz_rows(rows):
    """Three finite coordinates per row, or ValueError before any native call."""
    out = []
    for row in rows:
        if len(row) != 3:
            raise ValueError("invalid Rebuild input schema")
        xyz = tuple(float(c) for c in row)
        if not all(math.isfinite(c) for c in xyz):
            raise ValueError("invalid Rebuild input schema")
        out.append(xyz)
    return out


def fit(points, params, n, p, closed, ends):
    """Return exact control points/knots or named singular/too-large refusals.

    Invalid input raises ValueError; unavailable/stale/runtime failure raises
    NativeRebuildError. All lengths are validated before passing raw pointers.
    """
    global _native_calls
    binding = _fit_binding()
    try:
        if isinstance(n, bool) or isinstance(p, bool) or int(n) != n or int(p) != p or closed not in (False, True):
            raise ValueError("invalid Rebuild counts or closure")
        n, p, closed = int(n), int(p), bool(closed)
        samples = _xyz_rows(points)
        prm = [float(u) for u in params]
        end_rows = _xyz_rows(ends)
        if not samples or len(prm) != len(samples):
            raise ValueError("invalid Rebuild input schema")
        if p < 1 or (closed and (end_rows or n < 3 or p > n)) or (
                not closed and (len(end_rows) not in (2, 4) or n < p + 1)):
            raise ValueError("invalid Rebuild input schema")
        tangent = len(end_rows) == 4
        if tangent and (n < 4 or p < 2):
            raise ValueError("invalid Rebuild input schema")
        if n > 4096 or len(samples) > (1 << 20) or not all(math.isfinite(u) for u in prm):
            raise ValueError("invalid Rebuild input bounds or parameters")
        unknowns = 3 * n if closed else (2 + 3 * (n - 4) if tangent else 3 * (n - 2))
        if unknowns > 4096:
            return "too large"
        flat = array.array("d", (c for q in samples for c in q))
        prm_buf = array.array("d", prm)
        # never empty: a closed fit passes no ends, and ctypes needs a buffer
        end_values = array.array("d", (c for v in end_rows for c in v)) or array.array("d", [0.0])
        count = len(prm_buf)
        ctrl = array.array("d", bytes(24 * (n + p)))
        knots = array.array("d", bytes(8 * (n + 2 * p)))
        cv_count = ctypes.c_size_t()
    except (ValueError, TypeError, OverflowError) as exc:
        raise ValueError(f"invalid Rebuild input: {exc}") from exc
    try:
        code = binding.function((ctypes.c_double * len(flat)).from_buffer(flat),
                  (ctypes.c_double * count).from_buffer(prm_buf), count, n, p,
                  int(closed), int(tangent),
                  (ctypes.c_double * len(end_values)).from_buffer(end_values),
                  (ctypes.c_double * len(ctrl)).from_buffer(ctrl),
                  (ctypes.c_double * len(knots)).from_buffer(knots),
                  ctypes.byref(cv_count))
    except Exception as exc:
        raise NativeRebuildError(f"Rebuild native runtime failure: {exc}") from exc
    if code == ERR_SINGULAR:
        return "singular"
    if code == ERR_TOO_LARGE:
        return "too large"
    if code != 0:
        raise NativeRebuildError(f"Rebuild native runtime failure: status {code}")
    m = cv_count.value
    expected = n + p if closed else n
    if m != expected or 3 * m > len(ctrl) or m + p - 1 > len(knots):
        raise NativeRebuildError("Rebuild native malformed output: control count/capacity")
    values = ctrl[:3 * m]
    actual_knots = knots[:m + p - 1].tolist()
    if closed:
        expected_knots = [float(i) for i in range(n + 2 * p - 1)]
    else:
        inner = n - p - 1
        expected_knots = [0.0] * p + [(i + 1) / (inner + 1) for i in range(inner)] + [1.0] * p
    if not all(math.isfinite(v) for v in values) or actual_knots != expected_knots:
        raise NativeRebuildError("Rebuild native malformed output: finite controls/knots schema")
    if closed and list(ctrl[3 * n:3 * m]) != list(ctrl[:3 * p]):
        raise NativeRebuildError("Rebuild native malformed output: periodic controls")
    _native_calls += 1
    return (list(zip(ctrl[0:3 * m:3], ctrl[1:3 * m:3], ctrl[2:3 * m:3])),
            knots[:m + p - 1].tolist())


def _surface_fit_binding():
    global _surface_binding
    explicit = os.environ.get(_ENV)
    signature = ("env", explicit) if explicit is not None else ("packaged", None)
    binding = _surface_binding
    if binding is not None and binding.signature == signature:
        return binding
    with _lock:
        binding = _surface_binding
        if binding is not None and binding.signature == signature:
            return binding
        path = (str(Path(explicit).expanduser()) if explicit else "") if explicit is not None else str(
            Path(__file__).resolve().parent / "native" / _library_name())
        try:
            lib = ctypes.CDLL(path)
        except OSError as exc:
            raise NativeRebuildError(f"Rebuild surface native library unavailable: {signature}: {exc}") from exc
        try:
            version = lib.narwhal_pure_core_abi_version
            version.argtypes = []
            version.restype = ctypes.c_uint32
            if version() != 1:
                raise NativeRebuildError("Rebuild surface native library stale: requires core ABI 1")
            fn = lib.narwhal_pure_core_rebuild_surface_v1
        except AttributeError as exc:
            raise NativeRebuildError("Rebuild surface native library stale: missing ABI or surface fit symbol") from exc
        fn.argtypes = [ctypes.c_char_p, ctypes.c_size_t, ctypes.c_size_t, ctypes.c_size_t,
                       ctypes.c_size_t, ctypes.c_size_t, ctypes.c_ubyte, ctypes.c_ubyte,
                       ctypes.c_char_p, ctypes.c_size_t, ctypes.POINTER(ctypes.c_uint64), _D]
        fn.restype = ctypes.c_int32
        _surface_binding = _Binding(signature, lib, fn)
        return _surface_binding


def fit_surface(surface, point_count_u, degree_u, point_count_v, degree_v, closed_u, closed_v):
    """Rebuild a rhino3dm NurbsSurface via Rust `narwhal_pure_core_rebuild_surface_v1`.

    Python handles only the rhino3dm Encode/Decode and ctypes C ABI boundary.
    """
    global _native_surface_calls
    import rhino3dm as r3

    if not isinstance(surface, r3.NurbsSurface):
        raise ValueError("surface rebuild requires a NurbsSurface")
    for val in (point_count_u, degree_u, point_count_v, degree_v):
        if isinstance(val, bool) or int(val) != val or int(val) < 1:
            raise ValueError("invalid surface Rebuild counts or degrees")
    if closed_u not in (False, True) or closed_v not in (False, True):
        raise ValueError("invalid surface Rebuild closure flags")
    nu, pu = int(point_count_u), int(degree_u)
    nv, pv = int(point_count_v), int(degree_v)
    cu, cv = bool(closed_u), bool(closed_v)
    binding = _surface_fit_binding()
    encoded = surface.Encode()
    record = base64.b64decode(encoded["data"])
    room = _SURFACE_BUF_INIT
    length = ctypes.c_uint64()
    deviation = ctypes.c_double()
    out = None
    try:
        for _ in range(2):
            out = ctypes.create_string_buffer(room)
            code = binding.function(record, len(record), nu, pu, nv, pv, int(cu), int(cv),
                                    out, room, ctypes.byref(length), ctypes.byref(deviation))
            if code != _SURFACE_ROOM:
                break
            if not room < length.value <= _SURFACE_BUF_LIMIT:
                raise NativeRebuildError(f"Rebuild surface room protocol {length.value}")
            room = length.value
    except NativeRebuildError:
        raise
    except Exception as exc:
        raise NativeRebuildError(f"Rebuild surface native runtime failure: {exc}") from exc
    if code == ERR_SINGULAR:
        return "singular"
    if code == ERR_TOO_LARGE:
        return "too large"
    if code == _SURFACE_NOT_RECOGNISED:
        return "unrecognised"
    if code != 0 or not 0 < length.value <= room or not math.isfinite(deviation.value):
        raise NativeRebuildError(f"Rebuild surface native runtime failure: status {code}")
    result = r3.CommonObject.Decode({**encoded, "data": base64.b64encode(
        out.raw[:length.value]).decode("ascii")})
    if not isinstance(result, r3.NurbsSurface):
        raise NativeRebuildError("Rebuild surface record did not decode to a NurbsSurface")
    _native_surface_calls += 1
    return result, float(deviation.value)
