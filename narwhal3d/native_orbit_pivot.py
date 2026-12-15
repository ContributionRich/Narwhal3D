"""Thin ctypes bridge to the Rust orbit-pivot policy and turntable orbit math (#512).

Reuses the shared `narwhal_ui_core` library handle. All orbit-pivot selection policy
and rigid-body turntable orbit math live in Rust (`native/ui_core/src/orbit_pivot.rs`).
Missing or ABI-mismatched native support fails closed with `OrbitPivotNativeError`;
there is no Python fallback engine.
"""
from __future__ import annotations

import ctypes as C
import importlib.util
from pathlib import Path
import sys

if __package__:
    from . import native_textfield as _editor
else:
    _name = "_narwhal_native_textfield"
    if _name not in sys.modules:
        _spec = importlib.util.spec_from_file_location(_name, Path(__file__).with_name("native_textfield.py"))
        _mod = importlib.util.module_from_spec(_spec)
        sys.modules[_name] = _mod
        _spec.loader.exec_module(_mod)
    _editor = sys.modules[_name]

DEFAULT_ORBIT_SENSITIVITY_RAD_PER_PX = 0.007

_bound = None


class OrbitPivotNativeError(RuntimeError):
    """Raised when native orbit-pivot support is missing, incompatible, or rejects input."""


class _ResolveInput(C.Structure):
    _fields_ = [
        ("rotate_around_gumball", C.c_uint8),
        ("gumball_visible", C.c_uint8),
        ("_pad", C.c_uint8 * 6),
        ("gumball_origin", C.c_double * 3),
        ("view_location", C.c_double * 3),
    ]


class _ResolveOutput(C.Structure):
    _fields_ = [
        ("use_gumball_pivot", C.c_uint8),
        ("_pad", C.c_uint8 * 7),
        ("pivot", C.c_double * 3),
    ]


class _StepInput(C.Structure):
    _fields_ = [
        ("view_location", C.c_double * 3),
        ("view_rotation_wxyz", C.c_double * 4),
        ("pivot", C.c_double * 3),
        ("dx_px", C.c_double),
        ("dy_px", C.c_double),
        ("sensitivity", C.c_double),
    ]


class _StepOutput(C.Structure):
    _fields_ = [
        ("view_location", C.c_double * 3),
        ("view_rotation_wxyz", C.c_double * 4),
    ]


def library():
    global _bound
    try:
        lib = _editor.library()
    except Exception as exc:  # noqa: BLE001
        raise OrbitPivotNativeError(f"narwhal_ui_core orbit_pivot unavailable: {exc}") from exc
    if _bound is lib:
        return lib
    try:
        lib.narwhal_ui_orbit_pivot_abi.argtypes = []
        lib.narwhal_ui_orbit_pivot_abi.restype = C.c_uint32
        abi = int(lib.narwhal_ui_orbit_pivot_abi())
        if abi != 1:
            raise OrbitPivotNativeError(f"narwhal_ui_orbit_pivot_abi mismatch: expected 1, got {abi}")
        lib.narwhal_ui_orbit_pivot_resolve.argtypes = [
            C.POINTER(_ResolveInput), C.c_size_t, C.POINTER(_ResolveOutput), C.c_size_t,
        ]
        lib.narwhal_ui_orbit_pivot_resolve.restype = C.c_uint32
        lib.narwhal_ui_orbit_pivot_step.argtypes = [
            C.POINTER(_StepInput), C.c_size_t, C.POINTER(_StepOutput), C.c_size_t,
        ]
        lib.narwhal_ui_orbit_pivot_step.restype = C.c_uint32
    except OrbitPivotNativeError:
        raise
    except Exception as exc:  # noqa: BLE001
        raise OrbitPivotNativeError(f"narwhal_ui_core missing orbit_pivot exports: {exc}") from exc
    _bound = lib
    return lib


def resolve_orbit_pivot(rotate_around_gumball, gumball_visible, gumball_origin, view_location):
    """Return ``(use_gumball_pivot, (px, py, pz))`` from the Rust policy."""
    lib = library()
    req = _ResolveInput(
        rotate_around_gumball=1 if rotate_around_gumball else 0,
        gumball_visible=1 if gumball_visible else 0,
        gumball_origin=(C.c_double * 3)(float(gumball_origin[0]), float(gumball_origin[1]), float(gumball_origin[2])),
        view_location=(C.c_double * 3)(float(view_location[0]), float(view_location[1]), float(view_location[2])),
    )
    out = _ResolveOutput()
    st = int(lib.narwhal_ui_orbit_pivot_resolve(C.byref(req), C.sizeof(req), C.byref(out), C.sizeof(out)))
    if st != 0:
        raise OrbitPivotNativeError(f"narwhal_ui_orbit_pivot_resolve rejected input (status={st})")
    return bool(out.use_gumball_pivot), (float(out.pivot[0]), float(out.pivot[1]), float(out.pivot[2]))


def orbit_around_pivot(view_location, view_rotation_wxyz, pivot, dx_px, dy_px,
                       sensitivity=DEFAULT_ORBIT_SENSITIVITY_RAD_PER_PX):
    """Return ``((lx, ly, lz), (qw, qx, qy, qz))`` for one turntable orbit step."""
    lib = library()
    req = _StepInput(
        view_location=(C.c_double * 3)(float(view_location[0]), float(view_location[1]), float(view_location[2])),
        view_rotation_wxyz=(C.c_double * 4)(
            float(view_rotation_wxyz[0]), float(view_rotation_wxyz[1]),
            float(view_rotation_wxyz[2]), float(view_rotation_wxyz[3]),
        ),
        pivot=(C.c_double * 3)(float(pivot[0]), float(pivot[1]), float(pivot[2])),
        dx_px=float(dx_px),
        dy_px=float(dy_px),
        sensitivity=float(sensitivity),
    )
    out = _StepOutput()
    st = int(lib.narwhal_ui_orbit_pivot_step(C.byref(req), C.sizeof(req), C.byref(out), C.sizeof(out)))
    if st != 0:
        raise OrbitPivotNativeError(f"narwhal_ui_orbit_pivot_step rejected input (status={st})")
    return (
        (float(out.view_location[0]), float(out.view_location[1]), float(out.view_location[2])),
        (float(out.view_rotation_wxyz[0]), float(out.view_rotation_wxyz[1]),
         float(out.view_rotation_wxyz[2]), float(out.view_rotation_wxyz[3])),
    )
