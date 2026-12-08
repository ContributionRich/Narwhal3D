"""ctypes adapter for per-object Gumball frames in ``native/pure_core``.

All orthonormal frame math (planar frames, curve tangent/normal/binormal frames,
and primitive affine-recipe frames) executes in Rust. There is NO Python solver
fallback: when the native library is unavailable or an object type has no defined
frame, this module returns ``None`` with an explicit refusal reason so callers
never fall back silently to CPlane or World.
"""
from __future__ import annotations

import array
import ctypes
from pathlib import Path
import os
import sys
import threading

_ABI = 1
_ENV = "NARWHAL_PURE_CORE"
_FRAME_LEN = 12
_ERR_OK = 0
_CURVE_SAMPLES = 32

#: Primitive recipe kinds with canonical axis/frame conventions (`OURS:`):
#: - box: canonical [0..dx, 0..dy, 0..dz] mapped by `xform` (origin at box center)
#: - cylinder / cone / truncated_cone / tube: base in XY, height along +Z
#: - sphere / torus: centered at canonical origin, symmetry/major ring in XY
PRIMITIVE_RECIPE_KINDS = frozenset({
    "box",
    "cylinder",
    "sphere",
    "cone",
    "truncated_cone",
    "tube",
    "torus",
})

_UNSUPPORTED_TYPE_NAMES = frozenset({
    "Point",
    "Point3d",
    "PointCloud",
    "Mesh",
    "TextEntity",
    "TextDot",
    "Text",
    "Annotation",
    "Dimension",
    "LinearDimension",
    "AngularDimension",
    "RadialDimension",
    "Hatch",
    "Light",
    "InstanceReferenceGeometry",
})

_lock = threading.Lock()
_loaded = None
_library = None
_native_calls = 0


def _library_name() -> str:
    if sys.platform == "win32":
        return "narwhal_pure_core.dll"
    if sys.platform == "darwin":
        return "libnarwhal_pure_core.dylib"
    return "libnarwhal_pure_core.so"


def _lib():
    global _loaded, _library
    explicit = os.environ.get(_ENV)
    key = explicit or "<packaged>"
    if _loaded == key:
        return _library
    with _lock:
        if _loaded == key:
            return _library
        _loaded, _library = key, None
        path = (Path(explicit).expanduser() if explicit
                else Path(__file__).resolve().parent / "native" / _library_name())
        if not path.is_file():
            return None
        try:
            lib = ctypes.CDLL(str(path))
            lib.narwhal_pure_core_abi_version.argtypes = []
            lib.narwhal_pure_core_abi_version.restype = ctypes.c_uint32
            if lib.narwhal_pure_core_abi_version() != _ABI:
                return None
            dp = ctypes.POINTER(ctypes.c_double)
            sz = ctypes.c_size_t
            lib.narwhal_pure_core_gumball_frame_from_plane_v1.argtypes = [
                dp, sz, dp, sz]
            lib.narwhal_pure_core_gumball_frame_from_plane_v1.restype = ctypes.c_int32
            lib.narwhal_pure_core_gumball_frame_from_normal_v1.argtypes = [
                dp, sz, dp, sz, dp, sz]
            lib.narwhal_pure_core_gumball_frame_from_normal_v1.restype = ctypes.c_int32
            lib.narwhal_pure_core_gumball_frame_from_curve_points_v1.argtypes = [
                dp, sz, dp, sz, ctypes.c_double, dp, sz]
            lib.narwhal_pure_core_gumball_frame_from_curve_points_v1.restype = ctypes.c_int32
            lib.narwhal_pure_core_gumball_frame_from_xform_v1.argtypes = [
                dp, sz, dp, sz, dp, sz]
            lib.narwhal_pure_core_gumball_frame_from_xform_v1.restype = ctypes.c_int32
        except (AttributeError, OSError, ValueError):
            return None
        _library = lib
        return lib


def _reset_for_tests() -> None:
    global _loaded, _library, _native_calls
    with _lock:
        _loaded = None
        _library = None
        _native_calls = 0


def _doubles_buf(values):
    arr = array.array("d", (float(v) for v in values))
    return arr, (ctypes.c_double * len(arr)).from_buffer(arr)


def _unpack_frame(out_buf):
    vals = tuple(float(out_buf[i]) for i in range(_FRAME_LEN))
    return (vals[0:3], vals[3:6], vals[6:9], vals[9:12])


def _vec3(obj):
    if obj is None:
        return None
    if hasattr(obj, "X") and hasattr(obj, "Y") and hasattr(obj, "Z"):
        return (float(obj.X), float(obj.Y), float(obj.Z))
    if isinstance(obj, (tuple, list)) and len(obj) >= 3:
        return (float(obj[0]), float(obj[1]), float(obj[2]))
    return None


def frame_from_plane(origin, xaxis, yaxis):
    """Compute ``(origin, x, y, z)`` via Rust from plane origin and X/Y axes."""
    global _native_calls
    lib = _lib()
    if lib is None:
        return None
    o, x, y = _vec3(origin), _vec3(xaxis), _vec3(yaxis)
    if o is None or x is None or y is None:
        return None
    keep_in, in_ptr = _doubles_buf((*o, *x, *y))
    out_buf = (ctypes.c_double * _FRAME_LEN)()
    code = lib.narwhal_pure_core_gumball_frame_from_plane_v1(
        in_ptr, 9, out_buf, _FRAME_LEN)
    del keep_in
    if code != _ERR_OK:
        return None
    _native_calls += 1
    return _unpack_frame(out_buf)


def frame_from_normal(origin, normal, ref_dir=None):
    """Compute ``(origin, x, y, z)`` via Rust from origin, normal, and optional ref direction."""
    global _native_calls
    lib = _lib()
    if lib is None:
        return None
    o, n = _vec3(origin), _vec3(normal)
    if o is None or n is None:
        return None
    r = _vec3(ref_dir) if ref_dir is not None else None
    keep_on, on_ptr = _doubles_buf((*o, *n))
    if r is not None:
        keep_r, r_ptr = _doubles_buf(r)
        r_len = 3
    else:
        keep_r, r_ptr, r_len = None, ctypes.POINTER(ctypes.c_double)(), 0
    out_buf = (ctypes.c_double * _FRAME_LEN)()
    code = lib.narwhal_pure_core_gumball_frame_from_normal_v1(
        on_ptr, 6, r_ptr, r_len, out_buf, _FRAME_LEN)
    del keep_on, keep_r
    if code != _ERR_OK:
        return None
    _native_calls += 1
    return _unpack_frame(out_buf)


def frame_from_curve_points(points, tangent_hint=None, normal_hint=None,
                            planar_tol=1e-6):
    """Compute ``(origin, x, y, z)`` via Rust from sampled curve points and optional hints."""
    global _native_calls
    lib = _lib()
    if lib is None or not points or len(points) < 2:
        return None
    flat = []
    for p in points:
        v = _vec3(p)
        if v is None:
            return None
        flat.extend(v)
    hints = []
    if tangent_hint is not None or normal_hint is not None:
        t = _vec3(tangent_hint) if tangent_hint is not None else (0.0, 0.0, 0.0)
        if t is None:
            return None
        hints.extend(t)
        if normal_hint is not None:
            n = _vec3(normal_hint)
            if n is None:
                return None
            hints.extend(n)
    keep_pts, pts_ptr = _doubles_buf(flat)
    if hints:
        keep_hints, hints_ptr = _doubles_buf(hints)
        hints_len = len(hints)
    else:
        keep_hints, hints_ptr, hints_len = None, ctypes.POINTER(ctypes.c_double)(), 0
    out_buf = (ctypes.c_double * _FRAME_LEN)()
    code = lib.narwhal_pure_core_gumball_frame_from_curve_points_v1(
        pts_ptr, len(points), hints_ptr, hints_len, float(planar_tol),
        out_buf, _FRAME_LEN)
    del keep_pts, keep_hints
    if code != _ERR_OK:
        return None
    _native_calls += 1
    return _unpack_frame(out_buf)


def frame_from_xform(xform16, local_origin=None):
    """Compute ``(origin, x, y, z)`` via Rust from a 16-float row-major transform."""
    global _native_calls
    lib = _lib()
    if lib is None or not xform16 or len(xform16) != 16:
        return None
    keep_xf, xf_ptr = _doubles_buf(xform16)
    if local_origin is not None:
        loc = _vec3(local_origin)
        if loc is None:
            return None
        keep_loc, loc_ptr = _doubles_buf(loc)
        loc_len = 3
    else:
        keep_loc, loc_ptr, loc_len = None, ctypes.POINTER(ctypes.c_double)(), 0
    out_buf = (ctypes.c_double * _FRAME_LEN)()
    code = lib.narwhal_pure_core_gumball_frame_from_xform_v1(
        xf_ptr, 16, loc_ptr, loc_len, out_buf, _FRAME_LEN)
    del keep_xf, keep_loc
    if code != _ERR_OK:
        return None
    _native_calls += 1
    return _unpack_frame(out_buf)


def _primitive_local_origin(recipe):
    kind = recipe.get("kind")
    if kind == "box":
        return (
            0.5 * float(recipe.get("dx", 0.0)),
            0.5 * float(recipe.get("dy", 0.0)),
            0.5 * float(recipe.get("dz", 0.0)),
        )
    if kind in ("cylinder", "cone", "truncated_cone", "tube"):
        return (0.0, 0.0, 0.5 * float(recipe.get("height", 0.0)))
    return (0.0, 0.0, 0.0)


def _curve_frame(geom):
    # OURS: Circle / Arc / Ellipse carry an intrinsic Plane (`Origin`, `XAxis`, `YAxis`).
    for getter in ("TryGetCircle", "TryGetArc", "TryGetEllipse"):
        fn = getattr(geom, getter, None)
        if callable(fn):
            try:
                prim = fn()
            except Exception:  # noqa: BLE001
                prim = None
            plane = getattr(prim, "Plane", None) if prim is not None else None
            if plane is not None:
                frame = frame_from_plane(plane.Origin, plane.XAxis, plane.YAxis)
                if frame is not None:
                    return frame, None

    is_linear = False
    lin_fn = getattr(geom, "IsLinear", None)
    if callable(lin_fn):
        try:
            is_linear = bool(lin_fn())
        except Exception:  # noqa: BLE001
            is_linear = False
    if type(geom).__name__ == "LineCurve":
        is_linear = True

    tangent_hint = None
    tan_attr = getattr(geom, "TangentAtStart", None)
    if tan_attr is not None:
        tangent_hint = _vec3(tan_attr)

    normal_hint = None
    pts = []
    if is_linear:
        p0 = _vec3(getattr(geom, "PointAtStart", None))
        p1 = _vec3(getattr(geom, "PointAtEnd", None))
        if p0 is not None and p1 is not None:
            pts = [p0, p1]
    if not pts:
        dom = getattr(geom, "Domain", None)
        point_at = getattr(geom, "PointAt", None)
        if dom is not None and callable(point_at):
            t0, t1 = float(dom.T0), float(dom.T1)
            for i in range(_CURVE_SAMPLES):
                t = t1 if i == _CURVE_SAMPLES - 1 else t0 + (t1 - t0) * i / (_CURVE_SAMPLES - 1)
                p = _vec3(point_at(t))
                if p is not None:
                    pts.append(p)
            deriv_at = getattr(geom, "DerivativeAt", None)
            if callable(deriv_at):
                try:
                    derivs = deriv_at(t0, 2)
                    if tangent_hint is None and len(derivs) >= 2:
                        tangent_hint = _vec3(derivs[1])
                    if len(derivs) >= 3:
                        normal_hint = _vec3(derivs[2])
                except Exception:  # noqa: BLE001
                    pass
    if not pts:
        raw_pts = getattr(geom, "Points", None)
        if raw_pts is not None:
            try:
                pts = [v for v in (_vec3(p) for p in raw_pts) if v is not None]
            except Exception:  # noqa: BLE001
                pts = []

    if len(pts) < 2:
        return None, type(geom).__name__

    # OURS: Straight lines have infinitely many planes, so route to tangent + world-up
    # frame (`planar_tol = 0.0`). Non-planar curves likewise pass `planar_tol = 0.0`.
    planar_tol = 0.0
    if not is_linear:
        planar_ok = True
        is_planar_fn = getattr(geom, "IsPlanar", None)
        if callable(is_planar_fn):
            try:
                planar_ok = bool(is_planar_fn())
            except Exception:  # noqa: BLE001
                planar_ok = False
        if planar_ok:
            xs = [p[0] for p in pts]
            ys = [p[1] for p in pts]
            zs = [p[2] for p in pts]
            span = max(max(xs) - min(xs), max(ys) - min(ys), max(zs) - min(zs))
            planar_tol = max(1e-6, 1e-6 * span)

    frame = frame_from_curve_points(
        pts,
        tangent_hint=tangent_hint,
        normal_hint=normal_hint,
        planar_tol=planar_tol,
    )
    if frame is None:
        return None, type(geom).__name__
    return frame, None


def _planar_surface_frame(surf, normal_source=None):
    is_planar_fn = getattr(surf, "IsPlanar", None)
    if not callable(is_planar_fn):
        return None
    try:
        if not is_planar_fn():
            return None
    except Exception:  # noqa: BLE001
        return None
    dom_fn = getattr(surf, "Domain", None)
    point_at = getattr(surf, "PointAt", None)
    normal_at = getattr(normal_source or surf, "NormalAt", None)
    if not (callable(dom_fn) and callable(point_at) and callable(normal_at)):
        return None
    try:
        du, dv = dom_fn(0), dom_fn(1)
        um = 0.5 * (float(du.T0) + float(du.T1))
        vm = 0.5 * (float(dv.T0) + float(dv.T1))
        origin = _vec3(point_at(um, vm))
        normal = _vec3(normal_at(um, vm))
        p_u0 = _vec3(point_at(float(du.T0), vm))
        p_u1 = _vec3(point_at(float(du.T1), vm))
    except Exception:  # noqa: BLE001
        return None
    ref_dir = None
    if p_u0 is not None and p_u1 is not None:
        ref_dir = (p_u1[0] - p_u0[0], p_u1[1] - p_u0[1], p_u1[2] - p_u0[2])
    if origin is None or normal is None:
        return None
    return frame_from_normal(origin, normal, ref_dir=ref_dir)


def object_frame_for_geometry(geom, *, recipe=None, picture_frame=None):
    """Return ``((origin, xaxis, yaxis, zaxis), None)`` or ``(None, refusal_reason)``.

    Refuses explicitly without fallback when the native library is unavailable or when
    `geom` has no defined per-object frame.
    """
    if geom is None:
        return None, "missing geometry"
    if _lib() is None:
        return None, "native pure_core library is unavailable"

    # 1. Picture surfaces carry an explicit image frame `(origin, u, v)`.
    if isinstance(picture_frame, dict):
        frame = frame_from_plane(
            picture_frame.get("origin"),
            picture_frame.get("u"),
            picture_frame.get("v"),
        )
        if frame is not None:
            return frame, None

    # 2. Solid primitives with a recorded axis/frame recipe `xform`.
    if isinstance(recipe, dict):
        rkind = recipe.get("kind")
        if rkind in PRIMITIVE_RECIPE_KINDS:
            xform = recipe.get("xform")
            if isinstance(xform, (list, tuple)) and len(xform) == 16:
                frame = frame_from_xform(xform, _primitive_local_origin(recipe))
                if frame is not None:
                    return frame, None
            return None, f"{rkind} (invalid transform)"

    tname = type(geom).__name__
    if tname in _UNSUPPORTED_TYPE_NAMES:
        return None, tname

    # 3. Single planar face / Brep (without primitive recipe).
    faces = getattr(geom, "Faces", None)
    if faces is not None:
        try:
            face_count = len(faces)
        except Exception:  # noqa: BLE001
            face_count = 0
        if face_count == 1:
            face = faces[0]
            underlying = getattr(face, "UnderlyingSurface", None)
            surf = underlying() if callable(underlying) else face
            frame = _planar_surface_frame(surf, normal_source=face)
            if frame is not None:
                return frame, None
        rkind = recipe.get("kind") if isinstance(recipe, dict) else None
        return None, f"{tname} ({rkind})" if rkind else tname

    # 4. Standalone planar surface (PlaneSurface / planar NurbsSurface).
    if callable(getattr(geom, "NormalAt", None)) and callable(getattr(geom, "IsPlanar", None)):
        frame = _planar_surface_frame(geom)
        if frame is not None:
            return frame, None
        return None, f"{tname} (non-planar surface)"

    # 5. Curves (planar or 3D tangent/normal/binormal).
    if any(callable(getattr(geom, attr, None)) for attr in (
            "TryGetCircle", "TryGetArc", "TryGetEllipse", "PointAt", "IsLinear")):
        return _curve_frame(geom)

    return None, tname
