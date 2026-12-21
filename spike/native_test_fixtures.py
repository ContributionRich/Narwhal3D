"""Exact native test fixtures for the document and AI host suites (test-only).

Thin ctypes glue over `narwhal_geometry_core_document_test_fixture_v1`
(native/geometry_core/cpp/document_test_fixtures.inc). Every shape is built by stock
OCCT natively and returned as exact BinTools bytes; Python only moves the bytes.
"""
import ctypes
import struct

from narwhal3d import native_geometry
from narwhal3d.kernel import occt_backend as ob


def fixture_bytes(kind, shape=None, params=()):
    data = None if shape is None else bytes(ob.shape_to_bytes(shape, triangles=False))
    values = (ctypes.c_double * max(len(params), 1))(*params)
    length, count = (len(data) if data else 0), len(params)
    with native_geometry._lock:
        fn = native_geometry._load_locked().library.narwhal_geometry_core_document_test_fixture_v1
        fn.argtypes = [ctypes.c_uint32, ctypes.c_char_p, ctypes.c_size_t,
                       ctypes.POINTER(ctypes.c_double), ctypes.c_size_t,
                       ctypes.POINTER(ctypes.c_ubyte), ctypes.c_size_t]
        fn.restype = ctypes.c_int64
        size = fn(kind, data, length, values if count else None, count, None, 0)
        if size == 0:
            return b''
        if not 0 < size <= native_geometry.MAX_BUFFER_BYTES:
            raise AssertionError(f'native test fixture {kind} refused ({size})')
        out = (ctypes.c_ubyte * size)()
        if fn(kind, data, length, values if count else None, count, out, size) != size:
            raise AssertionError(f'native test fixture {kind} changed size')
    return bytes(out)


def fixture(kind, shape=None, params=(), as_type='TopoDS_Shape'):
    return ob.shape_from_bytes(fixture_bytes(kind, shape, params), as_type)


def doubles(kind, shape, params=()):
    data = fixture_bytes(kind, shape, params)
    return struct.unpack(f'<{len(data) // 8}d', data)


def meshed(shape):
    """`shape` after the viewport mesher ran on it (cache state only, no triangles kept)."""
    return fixture(1, shape)


def toggled(shape, flag):
    """`shape` with one top-level flag inverted: Closed, Convex, Orientable, Infinite,
    Checked or Modified."""
    names = ('Closed', 'Convex', 'Orientable', 'Infinite', 'Checked', 'Modified')
    return fixture(2, shape, (names.index(flag),))


def bezier_edge(x):
    return fixture(5, params=(x,), as_type='TopoDS_Edge')


def rectangles(*rects):
    """One XY-plane face ``(u0, u1, v0, v1)``, or a compound of several."""
    flat = [float(v) for rect in rects for v in rect]
    return fixture(6, params=flat, as_type='TopoDS_Face' if len(rects) == 1 else 'TopoDS_Compound')


def surface_patch(face, index, count):
    """The face's own surface over U slice `index` of `count` of its UV bounds."""
    return fixture(8, face, (index, count), as_type='TopoDS_Face')


def z_cylinders(shape):
    """``[(x, y, radius, zmin, zmax)]`` of every Z-axis cylindrical face of `shape`."""
    values = doubles(10, shape)
    return [values[i:i + 5] for i in range(0, len(values), 5)]


def point_states(shape, points, tol):
    """Stock OCCT solid classification per point: 0 IN, 1 OUT, 2 ON, 3 UNKNOWN."""
    return [int(v) for v in doubles(11, shape, (tol, *[c for p in points for c in p]))]
