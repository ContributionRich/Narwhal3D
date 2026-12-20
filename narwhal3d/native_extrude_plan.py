"""Required Rust ctypes adapter for ExtrudeCrv / ExtrudeSrf / the unified Extrude.

Rust (`native/pure_core/src/extrude_plan.rs`) owns:
- two-point Direction normalization;
- the default direction (plane normal facing the CPlane, else the CPlane's z);
- SetBasePoint signed projection distance;
- the unified Extrude parameter set, direction resolution, taper clamping and
  collapse detection.

Python here is strictly ctypes FFI marshalling; there is no Python fallback.
"""
from __future__ import annotations

import collections
import ctypes
from functools import lru_cache
import os
from pathlib import Path
import sys

ERR_OK = 0
ERR_INVALID = -1
ERR_DEGENERATE = -4
ERR_MISSING_AXIS = -5
ERR_TAPER_COLLAPSE = -6

#: Direction modes shared with `DirectionMode` in extrude_plan.rs.
DIRECTION_NORMAL, DIRECTION_X, DIRECTION_Y, DIRECTION_Z, DIRECTION_VIEW, \
    DIRECTION_PICK_AXIS = range(6)
DIRECTION_CODES = {
    "normal": DIRECTION_NORMAL, "x": DIRECTION_X, "y": DIRECTION_Y,
    "z": DIRECTION_Z, "view": DIRECTION_VIEW, "pick axis": DIRECTION_PICK_AXIS,
    "pickaxis": DIRECTION_PICK_AXIS, "pick_axis": DIRECTION_PICK_AXIS,
}

MODE_STRAIGHT, MODE_TAPERED = 0, 1
MODE_CODES = {"straight": MODE_STRAIGHT, "tapered": MODE_TAPERED}

PLAN_CLAMPED = 1 << 0
PLAN_SPLIT_HALVES = 1 << 1

ExtrudePlan = collections.namedtuple(
    "ExtrudePlan",
    "direction start end taper_deg taper_growth clamped split_halves")


@lru_cache(maxsize=4)
def _binding(path):
    suffix = (
        "narwhal_pure_core.dll"
        if sys.platform == "win32"
        else "libnarwhal_pure_core.so"
    )
    library_path = Path(path).expanduser() if path else Path(__file__).parent / "native" / suffix
    try:
        lib = ctypes.CDLL(str(library_path))
        core_abi = lib.narwhal_pure_core_abi_version
        core_abi.argtypes, core_abi.restype = [], ctypes.c_uint32
        plan_abi = lib.narwhal_pure_core_extrude_plan_abi
        plan_abi.argtypes, plan_abi.restype = [], ctypes.c_uint32
        if core_abi() != 1 or plan_abi() != 1:
            raise RuntimeError("Required Rust extrude planner ABI is stale; not replayed")

        f64_p = ctypes.POINTER(ctypes.c_double)

        fn_dir = lib.narwhal_pure_core_extrude_direction_v1
        fn_dir.argtypes = [f64_p, f64_p, f64_p]
        fn_dir.restype = ctypes.c_int32

        fn_dist = lib.narwhal_pure_core_extrude_signed_distance_v1
        fn_dist.argtypes = [f64_p, f64_p, f64_p, f64_p]
        fn_dist.restype = ctypes.c_int32

        fn_default = lib.narwhal_pure_core_extrude_default_direction_v1
        fn_default.argtypes = [f64_p, f64_p, f64_p]
        fn_default.restype = ctypes.c_int32

        unified_abi = lib.narwhal_pure_core_extrude_unified_abi
        unified_abi.argtypes, unified_abi.restype = [], ctypes.c_uint32
        if unified_abi() != 1:
            raise RuntimeError("Required Rust unified Extrude planner ABI is stale; not replayed")

        fn_direction = lib.narwhal_pure_core_extrude_direction_mode_v1
        fn_direction.argtypes = [ctypes.c_uint32, ctypes.c_uint32, f64_p, f64_p, f64_p, f64_p]
        fn_direction.restype = ctypes.c_int32

        fn_plan = lib.narwhal_pure_core_extrude_unified_plan_v1
        fn_plan.argtypes = [ctypes.c_uint32, ctypes.c_uint32, ctypes.c_double,
                            ctypes.c_double, ctypes.c_uint32, ctypes.c_uint32,
                            ctypes.c_uint32, ctypes.c_uint32, f64_p, f64_p, f64_p,
                            ctypes.c_double, f64_p]
        fn_plan.restype = ctypes.c_int32

        fn_extent = lib.narwhal_pure_core_extrude_profile_extent_v1
        fn_extent.argtypes = [f64_p, ctypes.c_size_t, f64_p]
        fn_extent.restype = ctypes.c_int32

        return fn_dir, fn_dist, fn_default, fn_direction, fn_plan, fn_extent
    except (OSError, AttributeError) as error:
        raise RuntimeError(
            "Required Rust extrude planner unavailable; not replayed"
        ) from error


def _fns():
    return _binding(os.environ.get("NARWHAL_PURE_CORE"))


def _vec3(values):
    return (ctypes.c_double * 3)(float(values[0]), float(values[1]), float(values[2]))


def direction_from_points(base, second):
    """Return unit direction vector from `base` to `second`, or raise ValueError."""
    a = _vec3(base)
    b = _vec3(second)
    out = (ctypes.c_double * 3)()
    rc = _fns()[0](a, b, out)
    if rc == ERR_DEGENERATE:
        raise ValueError("the two direction points coincide")
    if rc != ERR_OK:
        raise ValueError(f"invalid extrusion direction input ({rc})")
    return (float(out[0]), float(out[1]), float(out[2]))


def default_direction(normal, cplane_z):
    """`normal` turned to the positive `cplane_z` side, or `cplane_z` when it is None."""
    out = (ctypes.c_double * 3)()
    rc = _fns()[2](None if normal is None else _vec3(normal), _vec3(cplane_z), out)
    if rc != ERR_OK:
        raise ValueError(f"invalid extrusion direction input ({rc})")
    return (float(out[0]), float(out[1]), float(out[2]))


def signed_distance_from_base(base, point, direction):
    """Return signed projection of `point - base` along `direction`."""
    b = _vec3(base)
    p = _vec3(point)
    d = _vec3(direction)
    out = ctypes.c_double(0.0)
    rc = _fns()[1](b, p, d, ctypes.byref(out))
    if rc == ERR_DEGENERATE:
        raise ValueError("the extrusion direction is zero")
    if rc != ERR_OK:
        raise ValueError(f"invalid extrusion distance input ({rc})")
    return float(out.value)


def _code(table, value, label):
    if isinstance(value, str):
        try:
            return table[value.strip().lower()]
        except KeyError:
            raise ValueError(f"unknown {label} {value!r}") from None
    return int(value)


def _direction_error(rc):
    if rc == ERR_MISSING_AXIS:
        raise ValueError("no axis picked yet: pick an edge, axis or two points")
    if rc == ERR_DEGENERATE:
        raise ValueError("the extrusion direction is zero")
    if rc != ERR_OK:
        raise ValueError(f"invalid extrusion direction input ({rc})")


def resolve_direction(mode, flip=False, normal=None, camera_forward=(0.0, 1.0, 0.0),
                      picked_axis=None):
    """Unit extrusion direction for a `DirectionMode` (Rust `resolve_direction`)."""
    code = _code(DIRECTION_CODES, mode, "direction")
    out = (ctypes.c_double * 3)()
    rc = _fns()[3](
        code, 1 if flip else 0,
        None if normal is None else _vec3(normal),
        _vec3(camera_forward),
        None if picked_axis is None else _vec3(picked_axis),
        out)
    _direction_error(rc)
    return (float(out[0]), float(out[1]), float(out[2]))


def plan(params, normal=None, camera_forward=(0.0, 1.0, 0.0), picked_axis=None,
         profile_extent=0.0):
    """Plan one extrusion from the popup's parameter object.

    `params` has `mode`, `direction`, `distance`, `taper_angle`, `both_sides`,
    `flip`, `cap_ends` and `keep_original` (the spec's names; `direction_mode` and
    `taper_deg` are accepted too). Taper is CLAMPED to +-89 degrees and reported
    through `ExtrudePlan.clamped`; a taper that consumes the profile raises
    ValueError instead of failing silently.
    """
    mode = _code(MODE_CODES, params.get("mode", "Straight"), "extrude mode")
    direction = _code(DIRECTION_CODES, params.get("direction", params.get("direction_mode", "Normal")),
                      "direction")
    out = (ctypes.c_double * 8)()
    rc = _fns()[4](
        mode, direction,
        float(params.get("distance", 0.0)),
        float(params.get("taper_angle", params.get("taper_deg", 0.0))),
        1 if params.get("both_sides") else 0,
        1 if params.get("flip") else 0,
        1 if params.get("cap_ends", True) else 0,
        1 if params.get("keep_original") else 0,
        None if normal is None else _vec3(normal),
        _vec3(camera_forward),
        None if picked_axis is None else _vec3(picked_axis),
        float(profile_extent),
        out)
    if rc == ERR_TAPER_COLLAPSE:
        raise ValueError("taper collapses the profile at this distance")
    if rc == ERR_DEGENERATE:
        raise ValueError("the extrusion distance must not be zero")
    _direction_error(rc)
    flags = int(out[7])
    return ExtrudePlan(
        (float(out[0]), float(out[1]), float(out[2])),
        float(out[3]), float(out[4]), float(out[5]), float(out[6]),
        bool(flags & PLAN_CLAMPED), bool(flags & PLAN_SPLIT_HALVES))


def profile_extent(points):
    """Smallest centroid-to-boundary distance of a sampled profile (Rust)."""
    flat = [float(c) for p in points for c in p]
    buf = (ctypes.c_double * len(flat))(*flat) if flat else None
    out = ctypes.c_double(0.0)
    rc = _fns()[5](buf, len(flat) // 3, ctypes.byref(out))
    if rc != ERR_OK:
        raise ValueError(f"invalid profile for taper checking ({rc})")
    return float(out.value)
