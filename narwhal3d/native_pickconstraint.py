"""Required Rust pick-constraint, Ortho, and typed-size-cursor adapter.

Library selection is process-cached: set NARWHAL_PURE_CORE before first use, or
call reload_binding() explicitly at an idle qualification boundary. Missing,
wrong-ABI, or incomplete libraries fail closed with PickConstraintCoreUnavailable;
no Python fallback engine is ever invoked.
"""
from __future__ import annotations

import ctypes
from functools import lru_cache, partial
import math
import os
from pathlib import Path
import sys
import threading

from .native_coords import CoordsReply

_D = ctypes.POINTER(ctypes.c_double)
_U32P = ctypes.POINTER(ctypes.c_uint32)
_U8P = ctypes.POINTER(ctypes.c_uint8)
_SZP = ctypes.POINTER(ctypes.c_size_t)
_UTF32 = "utf-32-le" if sys.byteorder == "little" else "utf-32-be"

ERR_SHORT = -4


class PickConstraintCoreUnavailable(RuntimeError):
    """Raised when the required native pure_core pickconstraint ABI is unavailable."""


class Event(ctypes.Structure):
    _fields_ = [("byte_size", ctypes.c_uint32), ("operation", ctypes.c_uint32),
                ("input", ctypes.c_double * 32), ("output", ctypes.c_double * 4)]


class PickParseReplyV1(ctypes.Structure):
    _fields_ = [("kind", ctypes.c_uint32), ("slice_start", ctypes.c_uint32),
                ("slice_end", ctypes.c_uint32), ("reserved", ctypes.c_uint32),
                ("value", ctypes.c_double), ("coords_reply", CoordsReply)]


class PolylineHelpersPacketV1(ctypes.Structure):
    _fields_ = [
        ("byte_size", ctypes.c_uint32),
        ("flags", ctypes.c_uint32),
        ("prev", ctypes.c_double * 3),
        ("last", ctypes.c_double * 3),
        ("cursor", ctypes.c_double * 3),
        ("plane_x", ctypes.c_double * 3),
        ("plane_y", ctypes.c_double * 3),
        ("plane_z", ctypes.c_double * 3),
        ("aperture", ctypes.c_double),
        ("min_extent", ctypes.c_double),
        ("snapped_point", ctypes.c_double * 3),
        ("tangent_start", ctypes.c_double * 3),
        ("tangent_end", ctypes.c_double * 3),
        ("perp_start", ctypes.c_double * 3),
        ("perp_end", ctypes.c_double * 3),
        ("snap_kind", ctypes.c_uint32),
        ("segment_count", ctypes.c_uint32),
    ]


_binding = None
_load_error = None
_loaded = False
_lock = threading.Lock()
_local = threading.local()
_UNSET = object()


@lru_cache(maxsize=128)
def _u32_array(length):
    return ctypes.c_uint32 * length


def _encode_u32(text):
    if not text:
        return None, 0
    arr = _u32_array(len(text)).from_buffer_copy(text.encode(_UTF32, "surrogatepass"))
    return arr, len(text)


def _load_binding():
    explicit = os.environ.get("NARWHAL_PURE_CORE")
    name = ("narwhal_pure_core.dll" if sys.platform == "win32" else
            "libnarwhal_pure_core.dylib" if sys.platform == "darwin" else
            "libnarwhal_pure_core.so")
    path = (Path(explicit).expanduser() if explicit else
            Path(__file__).resolve().parent / "native" / name)
    try:
        lib = ctypes.CDLL(str(path))
        abi = lib.narwhal_pure_core_abi_version
        abi.argtypes, abi.restype = [], ctypes.c_uint32
        if abi() != 1:
            raise PickConstraintCoreUnavailable(f"unsupported pure_core ABI version at {path}")

        cap = lib.narwhal_pure_core_pickconstraint_v1_capability
        cap.argtypes, cap.restype = [], ctypes.c_uint32
        if cap() != 1:
            raise PickConstraintCoreUnavailable(f"unsupported pickconstraint v1 capability at {path}")

        fn = lib.narwhal_pure_core_pickconstraint_v1
        fn.argtypes = [ctypes.c_uint32, _D, ctypes.c_size_t, _D, ctypes.c_size_t]
        fn.restype = ctypes.c_int32

        event_cap = lib.narwhal_pure_core_pickconstraint_event_v1_capability
        event_cap.argtypes, event_cap.restype = [], ctypes.c_uint32
        if event_cap() != ctypes.sizeof(Event):
            raise PickConstraintCoreUnavailable(f"pickconstraint event v1 size mismatch at {path}")
        event = lib.narwhal_pure_core_pickconstraint_event_v1
        event.argtypes, event.restype = [ctypes.POINTER(Event)], ctypes.c_int32

        parse_cap = lib.narwhal_pure_core_pickconstraint_parse_v1_capability
        parse_cap.argtypes, parse_cap.restype = [], ctypes.c_uint32
        if parse_cap() != ctypes.sizeof(PickParseReplyV1):
            raise PickConstraintCoreUnavailable(f"pickconstraint parse v1 size mismatch at {path}")
        parse_fn = lib.narwhal_pure_core_pickconstraint_parse_v1
        parse_fn.argtypes = [
            _U32P, ctypes.c_size_t, _U32P, ctypes.c_size_t,
            ctypes.c_uint32, ctypes.c_uint32,
            ctypes.POINTER(PickParseReplyV1), ctypes.c_size_t,
            _U32P, ctypes.c_size_t, _SZP,
        ]
        parse_fn.restype = ctypes.c_int32

        desc_cap = lib.narwhal_pure_core_pickconstraint_describe_v1_capability
        desc_cap.argtypes, desc_cap.restype = [], ctypes.c_uint32
        if desc_cap() != 1:
            raise PickConstraintCoreUnavailable(f"pickconstraint describe v1 capability mismatch at {path}")
        desc_fn = lib.narwhal_pure_core_pickconstraint_describe_v1
        desc_fn.argtypes = [
            ctypes.c_uint32, ctypes.c_double,
            ctypes.c_uint32, ctypes.c_double,
            ctypes.c_uint32, ctypes.c_uint32, ctypes.c_double,
            _U8P, ctypes.c_size_t, _SZP,
        ]
        desc_fn.restype = ctypes.c_int32

        size_cap = lib.narwhal_pure_core_pickconstraint_size_cursor_v1_capability
        size_cap.argtypes, size_cap.restype = [], ctypes.c_uint32
        if size_cap() != 1:
            raise PickConstraintCoreUnavailable(f"pickconstraint size_cursor v1 capability mismatch at {path}")
        size_fn = lib.narwhal_pure_core_pickconstraint_size_cursor_v1
        size_fn.argtypes = [ctypes.c_uint32, _D, ctypes.c_size_t, _D, ctypes.c_size_t]
        size_fn.restype = ctypes.c_int32

        ortho_eff = lib.narwhal_pure_core_pickconstraint_ortho_effective_v1
        ortho_eff.argtypes = [ctypes.c_uint32, ctypes.c_uint32]
        ortho_eff.restype = ctypes.c_uint32

        policy_fn = lib.narwhal_pure_core_pickconstraint_prompt_policy_v1
        policy_fn.argtypes = [ctypes.c_uint32, ctypes.c_uint32, ctypes.c_size_t, ctypes.c_size_t]
        policy_fn.restype = ctypes.c_uint32

        helpers_cap = lib.narwhal_pure_core_polyline_helpers_v1_capability
        helpers_cap.argtypes, helpers_cap.restype = [], ctypes.c_uint32
        if helpers_cap() != ctypes.sizeof(PolylineHelpersPacketV1):
            raise PickConstraintCoreUnavailable(f"polyline_helpers v1 size mismatch at {path}")
        helpers_fn = lib.narwhal_pure_core_polyline_helpers_v1
        helpers_fn.argtypes = [ctypes.POINTER(PolylineHelpersPacketV1)]
        helpers_fn.restype = ctypes.c_int32

        fn._lib = lib
        fn.event = event
        fn.parse_fn = parse_fn
        fn.describe_fn = desc_fn
        fn.size_cursor_fn = size_fn
        fn.ortho_effective_fn = ortho_eff
        fn.prompt_policy_fn = policy_fn
        fn.polyline_helpers_fn = helpers_fn
        return fn
    except PickConstraintCoreUnavailable:
        raise
    except (OSError, AttributeError) as exc:
        raise PickConstraintCoreUnavailable(
            f"Required native pure_core pickconstraint ABI unavailable at {path}: {exc}"
        ) from exc


def binding():
    global _loaded, _binding, _load_error
    if _loaded:
        if _load_error is not None:
            raise _load_error
        return _binding
    with _lock:
        if _loaded:
            if _load_error is not None:
                raise _load_error
            return _binding
        try:
            fn = _load_binding()
        except PickConstraintCoreUnavailable as exc:
            _binding, _load_error, _loaded = None, exc, True
            raise
        _binding, _load_error, _loaded = fn, None, True
        return fn


def reload_binding():
    """Requalify after explicitly changing library selection; not an event hook."""
    global _loaded, _binding, _load_error
    with _lock:
        _loaded = False
        _binding = None
        _load_error = None
    return binding()


def _frame(plane):
    try:
        return (tuple(plane.origin), tuple(plane.xaxis), tuple(plane.yaxis), tuple(plane.zaxis))
    except AttributeError:
        return (tuple(plane.to_world(0.0, 0.0, 0.0)),
                tuple(plane.vector_to_world(1.0, 0.0, 0.0)),
                tuple(plane.vector_to_world(0.0, 1.0, 0.0)),
                tuple(plane.vector_to_world(0.0, 0.0, 1.0)))


def _failure(op, detail):
    raise RuntimeError(f"native pickconstraint v1 operation {op} failed ({detail}); no Python replay")


class Solver:
    def __init__(self, fn):
        self.fn = fn
        self.packet = Event()
        self.packet.byte_size = ctypes.sizeof(Event)
        self.inputs, self.output = self.packet.input, self.packet.output
        event = getattr(fn, "event", None)
        self.call = partial(event, ctypes.pointer(self.packet)) if event is not None else None
        if self.call is None:
            inp, out = ctypes.cast(self.inputs, _D), ctypes.cast(self.output, _D)
            self.calls = tuple(partial(fn, ctypes.c_uint32(op), inp, ctypes.c_size_t(32),
                                       out, ctypes.c_size_t(4)) for op in range(5))
        self.signature = None
        self.fixed = _UNSET

    def plane(self, frame):
        a = self.inputs
        for offset, values in zip((6, 9, 12, 15), frame):
            a[offset], a[offset + 1], a[offset + 2] = values

    def run(self, op, cursor=None):
        a = self.inputs
        if cursor is not None:
            a[3], a[4], a[5] = cursor
        if self.call is not None:
            self.packet.operation = op
            code = self.call()
        else:
            code = self.calls[op]()
        if code == 1 and op in (1, 2, 3):
            return None
        if code != 0:
            _failure(op, f"status {code}")
        if op == 3:
            r = self.output[3]
            if not math.isfinite(r) or r < 1e-12:
                _failure(op, "invalid radius output")
            return r
        x, y, z = self.output[0], self.output[1], self.output[2]
        if not (math.isfinite(x) and math.isfinite(y) and math.isfinite(z)):
            _failure(op, "non-finite output")
        return (x, y, z)


def constraint(owner, op, cursor=None):
    fn = binding()
    frame = _frame(owner.plane) if owner.angle is not None or owner.lock == "circle" else None
    solver = owner._native_solver
    if solver is None or solver.fn is not fn:
        solver = owner._native_solver = Solver(fn)
    signature = (owner.base, frame, owner.distance, owner.incremental, owner.angle,
                 owner.lock, owner.lock_dir, owner.lock_radius)
    if signature != solver.signature:
        solver.signature = None
        solver.fixed = _UNSET
        a = solver.inputs
        a[0], a[1], a[2] = owner.base
        a[3], a[4], a[5] = 0.0, 0.0, 0.0
        solver.plane(frame if frame is not None else ((0.0, 0.0, 0.0),) * 4)
        a[18], a[19], a[20] = owner.lock_dir or (0.0, 0.0, 0.0)
        a[23] = owner.distance if owner.distance is not None else 0.0
        a[24] = owner.distance is not None
        a[25] = owner.angle if owner.angle is not None else 0.0
        a[26], a[27] = owner.angle is not None, owner.incremental
        a[28] = {None: 0, "direction": 1, "circle": 2}[owner.lock]
        a[29] = owner.lock_radius if owner.lock_radius is not None else 0.0
        if owner.distance is not None and not owner.incremental and (owner.angle is not None or owner.lock == "direction"):
            solver.fixed = solver.run(1)
            if solver.fixed is None:
                _failure(1, "status 1: missing fixed result")
        solver.signature = signature
    if op in (0, 1) and solver.fixed is not _UNSET:
        if cursor is not None and not (math.isfinite(cursor[0]) and math.isfinite(cursor[1]) and math.isfinite(cursor[2])):
            _failure(op, "status -2")
        return solver.fixed
    return solver.run(op, cursor)


def ortho(base, point, plane, angle):
    fn = binding()
    frame = _frame(plane)
    solver = getattr(_local, "ortho", None)
    if solver is None or solver.fn is not fn:
        solver = _local.ortho = Solver(fn)
    signature = (tuple(base), frame, angle)
    if signature != solver.signature:
        solver.signature = None
        solver.inputs[0], solver.inputs[1], solver.inputs[2] = base
        solver.plane(frame)
        solver.inputs[30] = angle
        solver.signature = signature
    return solver.run(4, point)


def ortho_effective(ortho_on, shift_held):
    fn = binding()
    return bool(fn.ortho_effective_fn(int(bool(ortho_on)), int(bool(shift_held))))


def parse(text, model_unit="Millimeters"):
    fn = binding()
    s = "" if text is None else str(text)
    in_buf, in_len = _encode_u32(s)
    ms = isinstance(model_unit, str)
    mod_buf, mod_len = _encode_u32(model_unit if ms else "")
    reply = PickParseReplyV1()
    err_cap = 256
    err_buf = _u32_array(err_cap)()
    err_len = ctypes.c_size_t(0)
    rc = fn.parse_fn(
        in_buf, in_len, mod_buf, mod_len, int(ms), 151,
        ctypes.byref(reply), ctypes.sizeof(PickParseReplyV1),
        err_buf, err_cap, ctypes.byref(err_len),
    )
    if rc == ERR_SHORT:
        err_cap = err_len.value
        err_buf = _u32_array(err_cap)()
        rc = fn.parse_fn(
            in_buf, in_len, mod_buf, mod_len, int(ms), 151,
            ctypes.byref(reply), ctypes.sizeof(PickParseReplyV1),
            err_buf, err_cap, ctypes.byref(err_len),
        )
    if rc != 0:
        _failure("parse", f"status {rc}")
    if reply.kind == 0:
        return None
    if reply.kind == 1:
        return ("distance", reply.value)
    if reply.kind == 2:
        return ("angle", reply.value)
    if reply.kind == 3:
        msg = ctypes.string_at(err_buf, err_len.value * 4).decode(_UTF32, "surrogatepass")
        return ("error", msg)
    _failure("parse", f"unexpected kind {reply.kind}")


def describe(has_angle, angle, has_distance, distance, incremental, lock_mode, lock_radius):
    fn = binding()
    cap = 128
    buf = (ctypes.c_uint8 * cap)()
    out_len = ctypes.c_size_t(0)
    a_val = 0.0 if angle is None else float(angle)
    d_val = 0.0 if distance is None else float(distance)
    r_val = 0.0 if lock_radius is None else float(lock_radius)
    rc = fn.describe_fn(
        int(bool(has_angle)), a_val,
        int(bool(has_distance)), d_val,
        int(bool(incremental)), int(lock_mode), r_val,
        buf, cap, ctypes.byref(out_len),
    )
    if rc == ERR_SHORT:
        cap = out_len.value
        buf = (ctypes.c_uint8 * cap)()
        rc = fn.describe_fn(
            int(bool(has_angle)), a_val,
            int(bool(has_distance)), d_val,
            int(bool(incremental)), int(lock_mode), r_val,
            buf, cap, ctypes.byref(out_len),
        )
    if rc != 0:
        _failure("describe", f"status {rc}")
    return bytes(buf[:out_len.value]).decode("utf-8")


def size_cursor_axis(origin, axis, value):
    fn = binding()
    inp = (ctypes.c_double * 13)(
        origin[0], origin[1], origin[2],
        axis[0], axis[1], axis[2],
        0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
        float(value),
    )
    out = (ctypes.c_double * 3)()
    rc = fn.size_cursor_fn(0, inp, 13, out, 3)
    if rc != 0:
        _failure("size_cursor_axis", f"status {rc}")
    return (out[0], out[1], out[2])


def size_cursor_radial(base, cursor, plane, value):
    fn = binding()
    try:
        xaxis, zaxis = tuple(plane.xaxis), tuple(plane.zaxis)
    except AttributeError:
        _origin, xaxis, _yaxis, zaxis = _frame(plane)
    inp = (ctypes.c_double * 13)(
        base[0], base[1], base[2],
        cursor[0], cursor[1], cursor[2],
        xaxis[0], xaxis[1], xaxis[2],
        zaxis[0], zaxis[1], zaxis[2],
        float(value),
    )
    out = (ctypes.c_double * 3)()
    rc = fn.size_cursor_fn(1, inp, 13, out, 3)
    if rc != 0:
        _failure("size_cursor_radial", f"status {rc}")
    return (out[0], out[1], out[2])


def prompt_policy(kind, flags, step_index=0, step_count=0):
    fn = binding()
    return bool(fn.prompt_policy_fn(int(kind), int(flags), int(step_index), int(step_count)))


def polyline_helpers(prev, last, cursor, plane, aperture=0.0, min_extent=0.0):
    """Thin ctypes boundary for Rust `polyline_helpers` tracking lines and snap."""
    fn = binding()
    _origin, xaxis, yaxis, zaxis = _frame(plane)
    pkt = PolylineHelpersPacketV1()
    pkt.byte_size = ctypes.sizeof(PolylineHelpersPacketV1)
    pkt.flags = 0
    for i in range(3):
        pkt.prev[i] = float(prev[i])
        pkt.last[i] = float(last[i])
        pkt.cursor[i] = float(cursor[i])
        pkt.plane_x[i] = float(xaxis[i])
        pkt.plane_y[i] = float(yaxis[i])
        pkt.plane_z[i] = float(zaxis[i])
    pkt.aperture = float(aperture)
    pkt.min_extent = float(min_extent)
    rc = fn.polyline_helpers_fn(ctypes.byref(pkt))
    if rc == 1:
        return None
    if rc != 0:
        _failure("polyline_helpers", f"status {rc}")
    snapped = (pkt.snapped_point[0], pkt.snapped_point[1], pkt.snapped_point[2])
    segments = (
        ((pkt.tangent_start[0], pkt.tangent_start[1], pkt.tangent_start[2]),
         (pkt.tangent_end[0], pkt.tangent_end[1], pkt.tangent_end[2])),
        ((pkt.perp_start[0], pkt.perp_start[1], pkt.perp_start[2]),
         (pkt.perp_end[0], pkt.perp_end[1], pkt.perp_end[2])),
    )
    return snapped, int(pkt.snap_kind), segments
