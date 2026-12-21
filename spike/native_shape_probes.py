"""Test-only access to the native exact-geometry probes (`cpp/shape_probes.inc`).

Python only serializes shapes and decodes doubles; OCCT itself runs in geometry_core.
"""
import ctypes

from narwhal3d import native_geometry as _ng
from narwhal3d.kernel import occt_backend as _ob

# GeomAbs_SurfaceType / GeomAbs_CurveType enum values (stock OCCT).
PLANE, CYLINDER, CONE, SPHERE, TORUS, BEZIER, BSPLINE, REVOLUTION, EXTRUSION = range(9)
LINE, CIRCLE = 0, 1
CURVE_BSPLINE = 6
_D = ctypes.POINTER(ctypes.c_double)


def _fn(name, argtypes, restype=ctypes.c_int64):
    library = _ng._load_locked().library
    fn = getattr(library, f"narwhal_geometry_core_{name}_v1")
    fn.argtypes, fn.restype = argtypes, restype
    return fn


def _data(shape):
    return bytes(_ob.shape_to_bytes(shape, triangles=False))


def _two_pass(name, head, tail):
    with _ng._lock:
        fn = _fn(name, head + [_D, ctypes.c_size_t])
        size = int(fn(*tail, None, 0))
        assert size >= 0, f"{name} refused ({size})"
        out = (ctypes.c_double * max(size, 1))()
        assert int(fn(*tail, out, size)) == size
    return list(out[:size])


def face_facts(shape):
    """Per unique face: dict(type, u, v, degrees, p) -- see `shape_probes.inc`."""
    data = _data(shape)
    flat = _two_pass("probe_face_facts", [ctypes.c_char_p, ctypes.c_size_t], [data, len(data)])
    rows = [flat[i:i + 16] for i in range(0, len(flat), 16)]
    return [{"type": int(r[0]), "u": (r[1], r[2]), "v": (r[3], r[4]),
             "degrees": (int(r[5]), int(r[6])), "p": r[7:16]} for r in rows]


def face_eval(shape, index, uvs):
    """BRepLProp_SLProps at absolute (u, v) on face `index` (1-based): dicts of point,
    normal, d1u, d2u, kmax, kmin."""
    data = _data(shape)
    flat_uv = [float(c) for uv in uvs for c in uv]
    arr = (ctypes.c_double * max(1, len(flat_uv)))(*flat_uv)
    flat = _two_pass("probe_face_eval", [ctypes.c_char_p, ctypes.c_size_t, ctypes.c_uint32, _D,
                                         ctypes.c_size_t],
                     [data, len(data), index, arr, len(uvs)])
    return [{"point": r[0:3], "normal": r[3:6], "d1u": r[6:9], "d2u": r[9:12],
             "kmax": r[12], "kmin": r[13]} for r in (flat[i:i + 14] for i in range(0, len(flat), 14))]


def edge_probe(shape, index=1, params=()):
    """Edge `index` (1-based): dict(type, first, last, degenerated, center, radius, knots,
    points, d1) with points/derivatives at absolute `params`."""
    data = _data(shape)
    arr = (ctypes.c_double * max(1, len(params)))(*[float(t) for t in params])
    flat = _two_pass("probe_edge", [ctypes.c_char_p, ctypes.c_size_t, ctypes.c_uint32, _D,
                                    ctypes.c_size_t],
                     [data, len(data), index, arr, len(params)])
    n = int(flat[8])
    tail = flat[9 + n:]
    return {"type": int(flat[0]), "first": flat[1], "last": flat[2],
            "degenerated": bool(flat[3]), "center": tuple(flat[4:7]), "radius": flat[7],
            "knots": flat[9:9 + n],
            "points": [tuple(tail[i:i + 3]) for i in range(0, len(tail), 6)],
            "d1": [tuple(tail[i + 3:i + 6]) for i in range(0, len(tail), 6)]}


def edge_count(shape):
    return len(_ob._unique_edges(shape))


def seam_continuity(shape):
    """(worst normal angle, worst normal-curvature jump, smooth samples) over shared edges."""
    data = _data(shape)
    out = (ctypes.c_double * 3)()
    with _ng._lock:
        fn = _fn("probe_seam_continuity", [ctypes.c_char_p, ctypes.c_size_t, _D], ctypes.c_int32)
        status = int(fn(data, len(data), out))
    assert status == 0, f"seam continuity refused ({status})"
    return out[0], out[1], int(out[2])


def _edge_fixture(kind, shape, a=0.0, b=0.0):
    data = _data(shape)
    bytep = ctypes.POINTER(ctypes.c_ubyte)
    with _ng._lock:
        fn = _fn("probe_edge_fixture", [ctypes.c_uint32, ctypes.c_char_p, ctypes.c_size_t,
                                        ctypes.c_double, ctypes.c_double, bytep, ctypes.c_size_t])
        size = int(fn(kind, data, len(data), a, b, None, 0))
        assert 0 < size <= _ng.MAX_BUFFER_BYTES, f"edge fixture {kind} refused ({size})"
        out = (ctypes.c_ubyte * size)()
        assert int(fn(kind, data, len(data), a, b, out, size)) == size
    return _ob.shape_from_bytes(bytes(out))


def trimmed_edge(shape, first, last):
    """The first edge's exact 3D curve as a new edge over [first, last]."""
    return _edge_fixture(0, shape, first, last)


def basis_edge(face):
    """The swept (revolution / extrusion) basis curve of `face` as an exact edge."""
    return _edge_fixture(1, face)
