"""Required Rust-backed constraint projection and boundary displacement math.

Python owns OCCT face/edge lookup, prompts, and command state; ``narwhal_pure_core``
owns unit-normal constraint projection for ``MoveEdge`` and plane-boundary
displacement calculation for ``MoveFace`` ``ToBoundary``. No Python fallback remains.
"""
from __future__ import annotations

import array
import ctypes
import math
import os
from pathlib import Path
import sys
import threading

_ABI_VERSION = 1
_SOLID_CONSTRAINTS_ABI = 1
_ENV_PATH = "NARWHAL_PURE_CORE"
_MAX_ADJACENT_FACES = 16
_SENTINEL_F64 = -9.876543210123456e299

_EDGE_MODES = {
    "FirstFaceNormal": 1,
    "SecondFaceNormal": 2,
    "AverageFacesNormal": 3,
}

_EDGE_REFUSALS = {
    1: "the selected edge has no adjacent faces",
    2: "a curved adjacent face has no single normal",
    3: "the selected edge has fewer than 2 adjacent faces",
    4: "the adjacent face normals cancel or are degenerate",
    5: "the selected edge has more than 2 adjacent faces",
}

_FACE_REFUSALS = {
    1: "a curved face has no single normal for ToBoundary",
    2: "the boundary face must be planar",
    3: "the face or boundary normal is degenerate",
    4: "the boundary plane is parallel to the move direction (unreachable)",
    5: "the face already lies on the boundary plane",
    6: "ToBoundary with a tilted (non-parallel) boundary plane is not implemented yet",
    7: "the boundary surface does not reach the moved face footprint",
}

_FP = ctypes.POINTER(ctypes.c_double)
_BP = ctypes.POINTER(ctypes.c_uint8)

_lock = threading.Lock()
_cache = None
_native_calls = 0


class NativeSolidConstraintsError(RuntimeError):
    """Required native solid-constraint support is missing, stale, or invalid."""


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
        raise NativeSolidConstraintsError(
            "NARWHAL_PURE_CORE is set to an empty string; "
            "refusing to fall back to the packaged library"
        )
    return ("env", explicit)


def _binding():
    global _cache
    signature = _signature_from_env()
    if _cache is not None and _cache[0] == signature:
        return _cache[1], _cache[2]
    path = (Path(signature[1]).expanduser() if signature[0] == "env"
            else Path(__file__).resolve().parent / "native" / _library_name())
    with _lock:
        if _cache is not None and _cache[0] == signature:
            return _cache[1], _cache[2]
        try:
            lib = ctypes.CDLL(str(path))
            version = lib.narwhal_pure_core_abi_version
            version.argtypes, version.restype = [], ctypes.c_uint32
            sc_abi = lib.narwhal_pure_core_solid_constraints_abi
            sc_abi.argtypes, sc_abi.restype = [], ctypes.c_uint32
            if version() != _ABI_VERSION or sc_abi() != _SOLID_CONSTRAINTS_ABI:
                raise NativeSolidConstraintsError(
                    f"solid constraints native ABI mismatch: {path}"
                )
            edge_fn = lib.narwhal_pure_core_move_edge_constrain_v1
            edge_fn.argtypes = [
                ctypes.c_uint32,
                _FP,
                _FP,
                _BP,
                ctypes.c_size_t,
                _FP,
            ]
            edge_fn.restype = ctypes.c_int32

            face_fn = lib.narwhal_pure_core_move_face_to_boundary_v1
            face_fn.argtypes = [
                ctypes.c_uint8,
                _FP,
                _FP,
                _FP,
                ctypes.c_uint8,
                _FP,
                _FP,
                _FP,
                _FP,
            ]
            face_fn.restype = ctypes.c_int32
        except (AttributeError, OSError) as exc:
            raise NativeSolidConstraintsError(
                f"required solid constraints native library missing or stale: {path}: {exc}"
            ) from exc
        _cache = (signature, edge_fn, face_fn, lib)
        return edge_fn, face_fn


def _pack_f64(values):
    if not values:
        return None, None
    floats = [float(v) for v in values]
    if array.array("d").itemsize == 8:
        buf = array.array("d", floats)
        view = (ctypes.c_double * len(buf)).from_buffer(buf)
        return buf, view
    view = (ctypes.c_double * len(floats))(*floats)
    return view, view


def _pack_u8(values):
    if not values:
        return None, None
    buf = array.array("B", (int(v) for v in values))
    view = (ctypes.c_uint8 * len(buf)).from_buffer(buf)
    return buf, view


def _alloc_out_vec3():
    if array.array("d").itemsize == 8:
        buf = array.array("d", [_SENTINEL_F64, _SENTINEL_F64, _SENTINEL_F64])
        view = (ctypes.c_double * 3).from_buffer(buf)
        return buf, view
    buf = (ctypes.c_double * 3)(_SENTINEL_F64, _SENTINEL_F64, _SENTINEL_F64)
    return buf, buf


def _validate_vec3(vec, label):
    if len(vec) != 3:
        raise ValueError(f"{label} must have 3 components")
    out = tuple(float(c) for c in vec)
    if not all(math.isfinite(c) for c in out):
        raise ValueError(f"{label} must contain finite numbers")
    return out


def _validate_bbox6(bbox, label):
    if len(bbox) != 6:
        raise ValueError(f"{label} must have 6 components (xmin,ymin,zmin,xmax,ymax,zmax)")
    out = tuple(float(c) for c in bbox)
    if not all(math.isfinite(c) for c in out):
        raise ValueError(f"{label} must contain finite numbers")
    if out[0] > out[3] or out[1] > out[4] or out[2] > out[5]:
        raise ValueError(f"{label} has min > max")
    return out


def _read_checked_out(out_buf):
    result = (float(out_buf[0]), float(out_buf[1]), float(out_buf[2]))
    if not all(math.isfinite(c) for c in result):
        raise NativeSolidConstraintsError("solid constraints native returned non-finite output")
    return result


def _ensure_untouched_sentinel(out_buf):
    for i in range(3):
        if out_buf[i] != _SENTINEL_F64:
            raise NativeSolidConstraintsError("solid constraints native error wrote output buffer")


def move_edge_constrain(mode_name, displacement, adjacent_normals):
    """Project 3D ``displacement`` along a ``MoveEdge`` face-normal constraint in Rust.

    ``adjacent_normals`` must be ordered deterministically (by ascending
    ``unique_faces`` index), where each entry is a 3-tuple normal or ``None`` for
    a curved face.
    """
    global _native_calls
    mode = _EDGE_MODES.get(mode_name)
    if mode is None:
        raise ValueError(f"unknown MoveEdge DirectionConstraint {mode_name!r}")
    disp = _validate_vec3(displacement, "displacement")
    normals_list = list(adjacent_normals)
    if len(normals_list) > _MAX_ADJACENT_FACES:
        raise ValueError(f"too many adjacent faces ({len(normals_list)})")

    flat_normals = []
    planar_flags = []
    for entry in normals_list:
        if entry is None:
            planar_flags.append(0)
            flat_normals.extend((0.0, 0.0, 0.0))
        else:
            planar_flags.append(1)
            flat_normals.extend(_validate_vec3(entry, "adjacent face normal"))

    edge_fn, _face_fn = _binding()
    _disp_owner, disp_ptr = _pack_f64(disp)
    _norm_owner, norm_ptr = _pack_f64(flat_normals)
    _flag_owner, flag_ptr = _pack_u8(planar_flags)
    out_buf, out_ptr = _alloc_out_vec3()

    try:
        code = edge_fn(mode, disp_ptr, norm_ptr, flag_ptr, len(normals_list), out_ptr)
    except (ctypes.ArgumentError, OSError, TypeError, ValueError) as exc:
        raise NativeSolidConstraintsError(f"MoveEdge constraint native ABI call failed: {exc}") from exc

    if code != 0:
        _ensure_untouched_sentinel(out_buf)
        reason = _EDGE_REFUSALS.get(code)
        if reason is not None:
            raise ValueError(reason)
        raise NativeSolidConstraintsError(f"MoveEdge constraint native protocol failure ({code})")

    result = _read_checked_out(out_buf)
    _native_calls += 1
    return result


def move_face_to_boundary(
    face_origin,
    face_normal,
    face_bbox,
    boundary_origin,
    boundary_normal,
    boundary_bbox,
    *,
    face_planar=True,
    boundary_planar=True,
):
    """Compute exact ``MoveFace`` ``ToBoundary`` translation vector in Rust."""
    global _native_calls
    fo = _validate_vec3(face_origin, "face origin")
    fn = _validate_vec3(face_normal, "face normal") if face_planar else (0.0, 0.0, 0.0)
    fb = _validate_bbox6(face_bbox, "face bbox")
    bo = _validate_vec3(boundary_origin, "boundary origin")
    bn = _validate_vec3(boundary_normal, "boundary normal") if boundary_planar else (0.0, 0.0, 0.0)
    bb = _validate_bbox6(boundary_bbox, "boundary bbox")

    _edge_fn, face_fn = _binding()
    _fo_owner, fo_ptr = _pack_f64(fo)
    _fn_owner, fn_ptr = _pack_f64(fn)
    _fb_owner, fb_ptr = _pack_f64(fb)
    _bo_owner, bo_ptr = _pack_f64(bo)
    _bn_owner, bn_ptr = _pack_f64(bn)
    _bb_owner, bb_ptr = _pack_f64(bb)
    out_buf, out_ptr = _alloc_out_vec3()

    try:
        code = face_fn(
            1 if face_planar else 0,
            fo_ptr,
            fn_ptr,
            fb_ptr,
            1 if boundary_planar else 0,
            bo_ptr,
            bn_ptr,
            bb_ptr,
            out_ptr,
        )
    except (ctypes.ArgumentError, OSError, TypeError, ValueError) as exc:
        raise NativeSolidConstraintsError(f"MoveFace ToBoundary native ABI call failed: {exc}") from exc

    if code != 0:
        _ensure_untouched_sentinel(out_buf)
        reason = _FACE_REFUSALS.get(code)
        if reason is not None:
            raise ValueError(reason)
        raise NativeSolidConstraintsError(f"MoveFace ToBoundary native protocol failure ({code})")

    result = _read_checked_out(out_buf)
    _native_calls += 1
    return result


def _reset_for_tests():
    global _cache, _native_calls
    with _lock:
        _cache = None
        _native_calls = 0
