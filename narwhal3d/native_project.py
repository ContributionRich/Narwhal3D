"""Required native ctypes adapter for `Project` direction, output layer, and Loose surface projection.

All computation runs in `native/pure_core/src/project_ops.rs`. There is no
Python fallback: if the required native exports are unavailable or stale,
every entry point raises `RuntimeError` without modifying document state.
"""
from __future__ import annotations

import ctypes
from functools import lru_cache
import math
import os
from pathlib import Path
import sys

_LIBRARY_NAME = (
    "narwhal_pure_core.dll" if sys.platform == "win32" else
    "libnarwhal_pure_core.so"
)
_PACKAGED_LIBRARY = str(Path(__file__).resolve().parent / "native" / _LIBRARY_NAME)

_DIR_MODE_CPLANE_Z = 0
_DIR_MODE_VIEW = 1

_OK = 0
_ERR_SHORT_BUFFER = 1
_ERR_NEEDS_TARGET = 1
_ERR_UNKNOWN_LAYER = 2
_ERR_INVALID = -1
_ERR_NO_VIEW_CAMERA = -2
_ERR_PARALLEL_TO_PLANE = -3
_ERR_MISS = -4
_ERR_PERSPECTIVE_VIEW = -6

TRIM_STATUS_MISS = 0
TRIM_STATUS_HIT = 1
TRIM_STATUS_OUTSIDE_TRIM = 2

_MAX_LAYER_NAME_BYTES = 1024 * 1024

_REQUIRED_MSG = (
    "Project native operations require narwhal_pure_core exports "
    "(narwhal_pure_core_project_direction_v2 / "
    "narwhal_pure_core_project_plane_matrix_v1 / "
    "narwhal_pure_core_project_point_plane_v1 / "
    "narwhal_pure_core_project_output_layer_v2 / "
    "narwhal_pure_core_project_points_nurbs_surface_v1 / "
    "narwhal_pure_core_project_points_brep_faces_v1 / "
    "narwhal_pure_core_project_loose_deviation_v1)"
)

_native_calls = 0


@lru_cache(maxsize=4)
def _load(path: str):
    try:
        lib = ctypes.CDLL(path)
        abi = lib.narwhal_pure_core_abi_version
        abi.argtypes = []
        abi.restype = ctypes.c_uint32
        if abi() != 1:
            return None

        fn_dir = lib.narwhal_pure_core_project_direction_v2
        fn_dir.argtypes = [
            ctypes.c_uint8,
            ctypes.POINTER(ctypes.c_double),
            ctypes.c_uint8,
            ctypes.POINTER(ctypes.c_double),
            ctypes.c_uint8,
            ctypes.c_uint8,
            ctypes.POINTER(ctypes.c_double),
        ]
        fn_dir.restype = ctypes.c_int32

        fn_mat = lib.narwhal_pure_core_project_plane_matrix_v1
        fn_mat.argtypes = [
            ctypes.POINTER(ctypes.c_double),
            ctypes.POINTER(ctypes.c_double),
            ctypes.c_uint8,
            ctypes.POINTER(ctypes.c_double),
            ctypes.POINTER(ctypes.c_double),
        ]
        fn_mat.restype = ctypes.c_int32

        fn_pt = lib.narwhal_pure_core_project_point_plane_v1
        fn_pt.argtypes = [
            ctypes.POINTER(ctypes.c_double),
            ctypes.POINTER(ctypes.c_double),
            ctypes.POINTER(ctypes.c_double),
            ctypes.c_uint8,
            ctypes.POINTER(ctypes.c_double),
            ctypes.POINTER(ctypes.c_double),
        ]
        fn_pt.restype = ctypes.c_int32

        fn_layer = lib.narwhal_pure_core_project_output_layer_v2
        fn_layer.argtypes = [
            ctypes.c_char_p,
            ctypes.c_size_t,
            ctypes.c_uint8,
            ctypes.c_int32,
            ctypes.c_uint8,
            ctypes.c_int32,
            ctypes.c_char_p,
            ctypes.c_size_t,
            ctypes.POINTER(ctypes.c_int32),
        ]
        fn_layer.restype = ctypes.c_int32

        fn_srf = lib.narwhal_pure_core_project_points_nurbs_surface_v1
        fn_srf.argtypes = [
            ctypes.c_size_t,
            ctypes.c_size_t,
            ctypes.c_size_t,
            ctypes.c_size_t,
            ctypes.POINTER(ctypes.c_double),
            ctypes.c_size_t,
            ctypes.POINTER(ctypes.c_double),
            ctypes.c_size_t,
            ctypes.POINTER(ctypes.c_double),
            ctypes.c_size_t,
            ctypes.POINTER(ctypes.c_double),
            ctypes.c_size_t,
            ctypes.POINTER(ctypes.c_double),
            ctypes.c_double,
            ctypes.POINTER(ctypes.c_double),
            ctypes.c_size_t,
            ctypes.POINTER(ctypes.c_size_t),
        ]
        fn_srf.restype = ctypes.c_int32

        fn_brep = lib.narwhal_pure_core_project_points_brep_faces_v1
        fn_brep.argtypes = [
            ctypes.c_size_t,
            ctypes.POINTER(ctypes.c_size_t),
            ctypes.POINTER(ctypes.c_size_t),
            ctypes.POINTER(ctypes.c_size_t),
            ctypes.POINTER(ctypes.c_size_t),
            ctypes.POINTER(ctypes.c_size_t),
            ctypes.POINTER(ctypes.c_size_t),
            ctypes.POINTER(ctypes.c_size_t),
            ctypes.POINTER(ctypes.c_double),
            ctypes.c_size_t,
            ctypes.POINTER(ctypes.c_double),
            ctypes.c_size_t,
            ctypes.POINTER(ctypes.c_double),
            ctypes.c_size_t,
            ctypes.c_size_t,
            ctypes.POINTER(ctypes.c_uint8),
            ctypes.POINTER(ctypes.c_size_t),
            ctypes.c_size_t,
            ctypes.POINTER(ctypes.c_size_t),
            ctypes.POINTER(ctypes.c_size_t),
            ctypes.POINTER(ctypes.c_size_t),
            ctypes.POINTER(ctypes.c_uint8),
            ctypes.POINTER(ctypes.c_double),
            ctypes.c_size_t,
            ctypes.POINTER(ctypes.c_double),
            ctypes.c_size_t,
            ctypes.POINTER(ctypes.c_double),
            ctypes.c_size_t,
            ctypes.POINTER(ctypes.c_double),
            ctypes.c_double,
            ctypes.POINTER(ctypes.c_double),
            ctypes.c_size_t,
            ctypes.POINTER(ctypes.c_uint8),
            ctypes.c_size_t,
            ctypes.POINTER(ctypes.c_int32),
            ctypes.c_size_t,
        ]
        fn_brep.restype = ctypes.c_int32

        fn_dev = lib.narwhal_pure_core_project_loose_deviation_v1
        fn_dev.argtypes = [
            ctypes.c_size_t,
            ctypes.POINTER(ctypes.c_double),
            ctypes.c_size_t,
            ctypes.POINTER(ctypes.c_double),
            ctypes.c_size_t,
            ctypes.c_size_t,
            ctypes.c_size_t,
            ctypes.c_size_t,
            ctypes.c_size_t,
            ctypes.POINTER(ctypes.c_double),
            ctypes.c_size_t,
            ctypes.POINTER(ctypes.c_double),
            ctypes.c_size_t,
            ctypes.POINTER(ctypes.c_double),
            ctypes.c_size_t,
            ctypes.POINTER(ctypes.c_double),
            ctypes.c_size_t,
            ctypes.POINTER(ctypes.c_double),
        ]
        fn_dev.restype = ctypes.c_int32

        return lib, fn_dir, fn_layer, fn_srf, fn_brep, fn_dev, fn_mat, fn_pt
    except (OSError, ValueError, AttributeError):
        return None


def _bindings():
    loaded = _load(os.environ.get("NARWHAL_PURE_CORE") or _PACKAGED_LIBRARY)
    if loaded is None:
        raise RuntimeError(f"{_REQUIRED_MSG}: export unavailable")
    return loaded


def _reset_for_tests():
    global _native_calls
    _native_calls = 0
    _load.cache_clear()


def resolve_direction(
    mode,
    cplane_normal,
    view_direction=None,
    *,
    check_plane_angle=True,
    is_perspective=False,
):
    """Resolve and normalize the projection direction via Rust pure_core.

    Returns a unit ``(dx, dy, dz)`` tuple. Raises ``ValueError`` for invalid
    modes, perspective viewports under ``Direction=View`` (`OURS:`), missing
    viewport camera (`Direction=View`), or a view direction parallel to the
    target CPlane. Raises ``RuntimeError`` if native core is unavailable.
    """
    global _native_calls
    if mode == "CPlaneZ":
        mode_code = _DIR_MODE_CPLANE_Z
    elif mode == "View":
        mode_code = _DIR_MODE_VIEW
    else:
        raise ValueError(f"Project: Direction must be CPlaneZ or View (got {mode!r})")

    try:
        n_arr = (ctypes.c_double * 3)(
            float(cplane_normal[0]), float(cplane_normal[1]), float(cplane_normal[2])
        )
    except (TypeError, ValueError, IndexError) as exc:
        raise ValueError("Project: invalid construction plane normal") from exc

    if view_direction is None:
        has_view = 0
        v_ptr = None
    else:
        try:
            v_arr = (ctypes.c_double * 3)(
                float(view_direction[0]), float(view_direction[1]), float(view_direction[2])
            )
        except (TypeError, ValueError, IndexError) as exc:
            raise ValueError("Project: invalid viewport camera direction") from exc
        has_view = 1
        v_ptr = v_arr

    _, fn_dir, _, _, _, _, _, _ = _bindings()
    out = (ctypes.c_double * 3)()
    code = fn_dir(
        mode_code,
        n_arr,
        has_view,
        v_ptr,
        1 if check_plane_angle else 0,
        1 if is_perspective else 0,
        out,
    )
    _native_calls += 1
    if code == _OK:
        return (float(out[0]), float(out[1]), float(out[2]))
    if code == _ERR_PERSPECTIVE_VIEW:
        raise ValueError(
            "Project: Direction=View in a perspective viewport is not implemented yet "
            "(switch to a parallel viewport or use Direction=CPlaneZ)"
        )
    if code == _ERR_NO_VIEW_CAMERA:
        raise ValueError(
            "Project: Direction=View requires an active viewport camera, "
            "which is not available here"
        )
    if code == _ERR_PARALLEL_TO_PLANE:
        raise ValueError(
            "Project: the active view direction lies in the construction plane; "
            "nothing projects along it"
        )
    if code == _ERR_INVALID:
        raise ValueError("Project: projection direction or plane normal is invalid")
    raise RuntimeError(f"{_REQUIRED_MSG}: unexpected status {code}")


def plane_projection_matrix(plane_origin, plane_normal, direction=None):
    """Compute the exact row-major 4x4 affine plane-projection matrix in Rust.

    Returns a 16-tuple of floats ``(M00..M33)``. Raises ``ValueError`` when the
    plane/direction is invalid or parallel to the plane, and ``RuntimeError``
    when the required native export is unavailable.
    """
    global _native_calls
    try:
        o_arr = (ctypes.c_double * 3)(
            float(plane_origin[0]), float(plane_origin[1]), float(plane_origin[2])
        )
        n_arr = (ctypes.c_double * 3)(
            float(plane_normal[0]), float(plane_normal[1]), float(plane_normal[2])
        )
    except (TypeError, ValueError, IndexError) as exc:
        raise ValueError("Project: invalid plane origin or normal") from exc
    if direction is None:
        has_dir = 0
        d_ptr = None
    else:
        try:
            d_arr = (ctypes.c_double * 3)(
                float(direction[0]), float(direction[1]), float(direction[2])
            )
        except (TypeError, ValueError, IndexError) as exc:
            raise ValueError("Project: invalid projection direction") from exc
        has_dir = 1
        d_ptr = d_arr

    _, _, _, _, _, _, fn_mat, _ = _bindings()
    out = (ctypes.c_double * 16)()
    code = fn_mat(o_arr, n_arr, has_dir, d_ptr, out)
    _native_calls += 1
    if code == _OK:
        return tuple(float(out[i]) for i in range(16))
    if code == _ERR_PARALLEL_TO_PLANE:
        raise ValueError(
            "Project: the projection direction lies in the plane; "
            "nothing projects along it"
        )
    if code == _ERR_INVALID:
        raise ValueError(
            "Project: the plane origin, normal, or projection direction is invalid"
        )
    raise RuntimeError(f"{_REQUIRED_MSG}: unexpected status {code}")


def project_point_onto_plane(point, plane_origin, plane_normal, direction=None):
    """Project a single 3-D point onto a plane along ``direction`` in Rust.

    Returns an ``(x, y, z)`` float tuple. Raises ``ValueError`` when the plane
    or direction is invalid or parallel to the plane, and ``RuntimeError`` when
    the required native export is unavailable.
    """
    global _native_calls
    try:
        p_arr = (ctypes.c_double * 3)(float(point[0]), float(point[1]), float(point[2]))
        o_arr = (ctypes.c_double * 3)(
            float(plane_origin[0]), float(plane_origin[1]), float(plane_origin[2])
        )
        n_arr = (ctypes.c_double * 3)(
            float(plane_normal[0]), float(plane_normal[1]), float(plane_normal[2])
        )
    except (TypeError, ValueError, IndexError) as exc:
        raise ValueError("Project: invalid point or plane") from exc
    if direction is None:
        has_dir = 0
        d_ptr = None
    else:
        try:
            d_arr = (ctypes.c_double * 3)(
                float(direction[0]), float(direction[1]), float(direction[2])
            )
        except (TypeError, ValueError, IndexError) as exc:
            raise ValueError("Project: invalid projection direction") from exc
        has_dir = 1
        d_ptr = d_arr

    _, _, _, _, _, _, _, fn_pt = _bindings()
    out = (ctypes.c_double * 3)()
    code = fn_pt(p_arr, o_arr, n_arr, has_dir, d_ptr, out)
    _native_calls += 1
    if code == _OK:
        return (float(out[0]), float(out[1]), float(out[2]))
    if code == _ERR_PARALLEL_TO_PLANE:
        raise ValueError(
            "Project: the projection direction lies in the plane; "
            "nothing projects along it"
        )
    if code == _ERR_INVALID:
        raise ValueError(
            "Project: the point, plane origin/normal, or projection direction is invalid"
        )
    raise RuntimeError(f"{_REQUIRED_MSG}: unexpected status {code}")


def resolve_output_layer(mode, input_layer=None, target_layer=None, layer_names=()):
    """Resolve `Project` `OutputLayer` (`Current`, `Input`, `TargetObject`, or named layer).

    Returns ``None`` for the document's active current layer or a non-negative
    ``int`` layer index. Raises ``ValueError`` for invalid/excluded modes and
    ``RuntimeError`` when the required native export is unavailable.
    """
    global _native_calls
    if type(mode) is not str:
        raise ValueError(f"Project: OutputLayer must be a string (got {mode!r})")
    try:
        mode_bytes = mode.encode("utf-8")
    except UnicodeEncodeError as exc:
        raise ValueError(f"Project: invalid OutputLayer {mode!r}") from exc
    if len(mode_bytes) > _MAX_LAYER_NAME_BYTES:
        raise ValueError("Project: OutputLayer exceeds maximum size")

    def _pack_layer(val, label):
        if val is None:
            return 0, 0
        if isinstance(val, bool) or not isinstance(val, int):
            raise ValueError(f"Project: invalid {label} layer index {val!r}")
        if not -0x8000_0000 <= val <= 0x7FFF_FFFF:
            raise ValueError(f"Project: {label} layer index out of range ({val!r})")
        return 1, val

    has_inp, inp_arg = _pack_layer(input_layer, "input")
    has_tgt, tgt_arg = _pack_layer(target_layer, "target")

    names_list = [str(n) for n in (layer_names or ())]
    if any("\0" in n for n in names_list):
        raise ValueError("Project: layer names must not contain NUL bytes")
    names_bytes = "\0".join(names_list).encode("utf-8") if names_list else b""
    if len(names_bytes) > _MAX_LAYER_NAME_BYTES:
        raise ValueError("Project: layer table exceeds maximum size")

    _, _, fn_layer, _, _, _, _, _ = _bindings()
    out_layer = ctypes.c_int32(-999)
    code = fn_layer(
        mode_bytes,
        len(mode_bytes),
        has_inp,
        inp_arg,
        has_tgt,
        tgt_arg,
        names_bytes,
        len(names_bytes),
        ctypes.byref(out_layer),
    )
    _native_calls += 1
    if code == _OK:
        val = int(out_layer.value)
        if val == -1:
            return None
        if val >= 0:
            return val
        raise RuntimeError(f"{_REQUIRED_MSG}: invalid resolved layer {val}")
    if code == _ERR_NEEDS_TARGET:
        raise ValueError(
            "Project: OutputLayer=TargetObject requires a target surface "
            "(enable Loose=Yes and select a target surface)"
        )
    if code == _ERR_UNKNOWN_LAYER:
        raise ValueError(
            f"Project: OutputLayer {mode!r} must be Current, Input, TargetObject, "
            "or an existing layer name"
        )
    if code == _ERR_INVALID:
        raise ValueError(f"Project: invalid OutputLayer arguments for {mode!r}")
    raise RuntimeError(f"{_REQUIRED_MSG}: unexpected status {code}")


def project_points_onto_nurbs_surface(
    degree_u,
    degree_v,
    cv_u,
    cv_v,
    knots_u,
    knots_v,
    srf_cvs,
    points,
    direction,
    tolerance,
):
    """Project 3D points along `direction` onto an exact rational NURBS surface.

    `srf_cvs` is a flat sequence of `cv_u * cv_v * 4` unweighted `(x, y, z, w)`
    floats in row-major `(i * cv_v + j)` order. `points` is a sequence of
    `(x, y, z)` triples.

    Returns a list of projected `(x, y, z)` tuples. Raises ``ValueError`` if
    any point misses the target surface or inputs are invalid.
    """
    global _native_calls
    pts_list = list(points)
    if not pts_list:
        raise ValueError("Project: no points to project onto surface")
    ku_arr = (ctypes.c_double * len(knots_u))(*[float(k) for k in knots_u])
    kv_arr = (ctypes.c_double * len(knots_v))(*[float(k) for k in knots_v])
    scvs_arr = (ctypes.c_double * len(srf_cvs))(*[float(c) for c in srf_cvs])
    pts_flat = []
    for p in pts_list:
        pts_flat.extend((float(p[0]), float(p[1]), float(p[2])))
    pts_arr = (ctypes.c_double * len(pts_flat))(*pts_flat)
    dir_arr = (ctypes.c_double * 3)(float(direction[0]), float(direction[1]), float(direction[2]))
    out_arr = (ctypes.c_double * len(pts_flat))()
    miss_idx = ctypes.c_size_t(0)

    _, _, _, fn_srf, _, _, _, _ = _bindings()
    code = fn_srf(
        int(degree_u),
        int(degree_v),
        int(cv_u),
        int(cv_v),
        ku_arr,
        len(ku_arr),
        kv_arr,
        len(kv_arr),
        scvs_arr,
        len(scvs_arr),
        pts_arr,
        len(pts_list),
        dir_arr,
        float(tolerance),
        out_arr,
        len(out_arr),
        ctypes.byref(miss_idx),
    )
    _native_calls += 1
    if code == _OK:
        return [
            (float(out_arr[3 * i]), float(out_arr[3 * i + 1]), float(out_arr[3 * i + 2]))
            for i in range(len(pts_list))
        ]
    if code == _ERR_MISS:
        raise ValueError(
            f"Project: Loose projection missed the target surface at control point "
            f"{int(miss_idx.value)} along the projection direction"
        )
    if code == _ERR_INVALID:
        raise ValueError("Project: invalid NURBS surface or projection inputs")
    raise RuntimeError(f"{_REQUIRED_MSG}: unexpected status {code}")


def project_points_onto_brep_faces(faces, points, direction, tolerance):
    """Project 3D points along `direction` across all faces of a Brep in one native call.

    Each element of `faces` is
    `(degree_u, degree_v, cv_u, cv_v, knots_u, knots_v, srf_cvs, trim_loops)`
    where `trim_loops` is `None` or a sequence of `(is_outer, edges)` pairs and
    each edge is `(degree, knots, cvs_xyzw, reversed)`.

    Returns a list of `(status, hit_xyz_or_None, face_index)` triples, one per
    input point, with nearest-hit selection across all faces performed in Rust.
    """
    global _native_calls
    faces_list = list(faces)
    pts_list = list(points)
    if not faces_list or not pts_list:
        raise ValueError("Project: no faces or points to project")

    f_deg_u, f_deg_v, f_cv_u, f_cv_v = [], [], [], []
    f_ku_cnt, f_kv_cnt, f_lp_cnt = [], [], []
    all_ku, all_kv, all_scvs = [], [], []
    lp_outer, lp_ecnt = [], []
    e_deg, e_cv_cnt, e_k_cnt, e_rev = [], [], [], []
    all_ek, all_ecvs = [], []

    for deg_u, deg_v, cv_u, cv_v, ku, kv, scvs, trim_loops in faces_list:
        ku_f = [float(k) for k in ku]
        kv_f = [float(k) for k in kv]
        scvs_f = [float(c) for c in scvs]
        f_deg_u.append(int(deg_u))
        f_deg_v.append(int(deg_v))
        f_cv_u.append(int(cv_u))
        f_cv_v.append(int(cv_v))
        f_ku_cnt.append(len(ku_f))
        f_kv_cnt.append(len(kv_f))
        all_ku.extend(ku_f)
        all_kv.extend(kv_f)
        all_scvs.extend(scvs_f)

        valid_loops = 0
        for is_outer, edges in (trim_loops or ()):
            edges_l = list(edges)
            if not edges_l:
                continue
            valid_loops += 1
            lp_outer.append(1 if is_outer else 0)
            lp_ecnt.append(len(edges_l))
            for edeg, eknots, ecvs, erev in edges_l:
                ek_f = [float(k) for k in eknots]
                ecvs_f = [float(c) for c in ecvs]
                e_deg.append(int(edeg))
                e_cv_cnt.append(len(ecvs_f) // 4)
                e_k_cnt.append(len(ek_f))
                e_rev.append(1 if erev else 0)
                all_ek.extend(ek_f)
                all_ecvs.extend(ecvs_f)
        f_lp_cnt.append(valid_loops)

    def _arr(ctype, seq):
        return (ctype * len(seq))(*seq) if seq else None

    pts_flat = []
    for p in pts_list:
        pts_flat.extend((float(p[0]), float(p[1]), float(p[2])))
    pts_arr = (ctypes.c_double * len(pts_flat))(*pts_flat)
    dir_arr = (ctypes.c_double * 3)(float(direction[0]), float(direction[1]), float(direction[2]))
    out_arr = (ctypes.c_double * len(pts_flat))()
    status_arr = (ctypes.c_uint8 * len(pts_list))()
    face_arr = (ctypes.c_int32 * len(pts_list))()

    _, _, _, _, fn_brep, _, _, _ = _bindings()
    code = fn_brep(
        len(faces_list),
        _arr(ctypes.c_size_t, f_deg_u),
        _arr(ctypes.c_size_t, f_deg_v),
        _arr(ctypes.c_size_t, f_cv_u),
        _arr(ctypes.c_size_t, f_cv_v),
        _arr(ctypes.c_size_t, f_ku_cnt),
        _arr(ctypes.c_size_t, f_kv_cnt),
        _arr(ctypes.c_size_t, f_lp_cnt),
        _arr(ctypes.c_double, all_ku),
        len(all_ku),
        _arr(ctypes.c_double, all_kv),
        len(all_kv),
        _arr(ctypes.c_double, all_scvs),
        len(all_scvs),
        len(lp_outer),
        _arr(ctypes.c_uint8, lp_outer),
        _arr(ctypes.c_size_t, lp_ecnt),
        len(e_deg),
        _arr(ctypes.c_size_t, e_deg),
        _arr(ctypes.c_size_t, e_cv_cnt),
        _arr(ctypes.c_size_t, e_k_cnt),
        _arr(ctypes.c_uint8, e_rev),
        _arr(ctypes.c_double, all_ek),
        len(all_ek),
        _arr(ctypes.c_double, all_ecvs),
        len(all_ecvs),
        pts_arr,
        len(pts_list),
        dir_arr,
        float(tolerance),
        out_arr,
        len(out_arr),
        status_arr,
        len(status_arr),
        face_arr,
        len(face_arr),
    )
    _native_calls += 1
    if code == _OK:
        results = []
        for i in range(len(pts_list)):
            st = int(status_arr[i])
            if st == TRIM_STATUS_HIT:
                results.append(
                    (
                        st,
                        (float(out_arr[3 * i]), float(out_arr[3 * i + 1]), float(out_arr[3 * i + 2])),
                        int(face_arr[i]),
                    )
                )
            else:
                results.append((st, None, -1))
        return results
    if code == _ERR_INVALID:
        raise ValueError("Project: invalid trimmed NURBS surface or projection inputs")
    raise RuntimeError(f"{_REQUIRED_MSG}: unexpected status {code}")


def measure_loose_deviation(
    curve_degree,
    curve_knots,
    curve_cvs,
    degree_u,
    degree_v,
    cv_u,
    cv_v,
    knots_u,
    knots_v,
    srf_cvs,
    direction,
    sample_count=65,
):
    """Measure maximum Euclidean deviation from a projected NURBS curve to a NURBS surface."""
    global _native_calls
    ck_arr = (ctypes.c_double * len(curve_knots))(*[float(k) for k in curve_knots])
    ccvs_arr = (ctypes.c_double * len(curve_cvs))(*[float(c) for c in curve_cvs])
    ku_arr = (ctypes.c_double * len(knots_u))(*[float(k) for k in knots_u])
    kv_arr = (ctypes.c_double * len(knots_v))(*[float(k) for k in knots_v])
    scvs_arr = (ctypes.c_double * len(srf_cvs))(*[float(c) for c in srf_cvs])
    dir_arr = (ctypes.c_double * 3)(float(direction[0]), float(direction[1]), float(direction[2]))
    out_dev = ctypes.c_double(0.0)

    _, _, _, _, _, fn_dev, _, _ = _bindings()
    code = fn_dev(
        int(curve_degree),
        ck_arr,
        len(ck_arr),
        ccvs_arr,
        len(ccvs_arr),
        int(degree_u),
        int(degree_v),
        int(cv_u),
        int(cv_v),
        ku_arr,
        len(ku_arr),
        kv_arr,
        len(kv_arr),
        scvs_arr,
        len(scvs_arr),
        dir_arr,
        int(sample_count),
        ctypes.byref(out_dev),
    )
    _native_calls += 1
    if code == _OK:
        val = float(out_dev.value)
        if not math.isfinite(val) or val < 0.0:
            raise RuntimeError(f"{_REQUIRED_MSG}: non-finite deviation {val!r}")
        return val
    if code == _ERR_INVALID:
        raise ValueError("Project: invalid curve or surface for deviation measurement")
    raise RuntimeError(f"{_REQUIRED_MSG}: unexpected status {code}")
