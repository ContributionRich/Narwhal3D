"""Test-only ctypes glue over the independent local-move oracle.

The oracle itself is C++ (native/geometry_core/cpp/local_move_oracle.inc), qualified by
the Rust tests in native/geometry_core/src/local_move_oracle.rs. It reads both shapes from
their BinTools bytes with stock OCCT only and shares nothing with the native producer.
Python remains only because the host suites that use it drive the Python bridge; it
serializes shapes and decodes doubles. Needs a geometry core built with the
`test-fixtures` feature. Indices are 1-based in TopExp::MapShapes order.
"""
import ctypes
import os
import sys
import types

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
if "narwhal3d" not in sys.modules:
    pkg = types.ModuleType("narwhal3d")
    pkg.__path__ = [os.path.join(ROOT, "narwhal3d")]
    sys.modules["narwhal3d"] = pkg

from narwhal3d import native_geometry as _ng  # noqa: E402
from narwhal3d.kernel import occt_backend as ob  # noqa: E402

KINDS = {"face": 1, "edge": 2, "vertex": 3}
VERDICTS = ("airtight", "topology", "selected", "containment", "unchanged",
            "face_subset", "positive_volume", "self_intersection")


def _query(op, a, b=None, kind=None, index=0, params=()):
    a = bytes(ob.shape_to_bytes(a, triangles=False))
    b = b"" if b is None else bytes(ob.shape_to_bytes(b, triangles=False))
    p = (ctypes.c_double * 5)(*[float(x) for x in params])
    with _ng._lock:
        fn = _ng._load_locked().library.narwhal_geometry_core_local_move_oracle_v1
        fn.restype = ctypes.c_int64
        fn.argtypes = [ctypes.c_uint32, ctypes.c_char_p, ctypes.c_size_t, ctypes.c_char_p,
                       ctypes.c_size_t, ctypes.c_uint32, ctypes.c_uint32,
                       ctypes.POINTER(ctypes.c_double), ctypes.c_size_t,
                       ctypes.POINTER(ctypes.c_double), ctypes.c_size_t]
        args = [op, a, len(a), b or None, len(b), KINDS.get(kind, 0), int(index), p,
                len(params)]
        size = int(fn(*args, None, 0))
        assert size >= 0, f"local-move oracle op {op} refused ({size})"
        out = (ctypes.c_double * max(size, 1))()
        assert int(fn(*args, out, size)) == size
    return list(out[:size])


def verdicts(before, after, kind, index, vector):
    """Each named acceptance condition for one local move."""
    values = _query(1, before, after, kind, index, tuple(vector))
    return {name: value == 1.0 for name, value in zip(VERDICTS, values)}


def validate_result(before, after, kind, index, vector):
    """True only when every verdict holds; prints the verdicts otherwise."""
    result = verdicts(before, after, kind, index, vector)
    if not all(result.values()):
        print(f"    oracle detail {kind}{index} {vector}: {result}")
    return all(result.values())


def independent_translated_matches(before, after, kind, index, vector, tolerance=None):
    """1-based ids of `after` parts matching the selected `before` part moved by `vector`
    (default bound: 128 ULPs of the largest coordinate, floored at 1e-9)."""
    params = tuple(vector) + (tolerance or 0.0,)
    return [int(i) for i in _query(2, before, after, kind, index, params)]


def strict_vertex_containment(before, after, kind, index, vector):
    return verdicts(before, after, kind, index, vector)["containment"]


def unchanged_faces_preserved(before, after, kind, index):
    return verdicts(before, after, kind, index, (0.0, 0.0, 0.0))["unchanged"]


def stored_tolerance(shape):
    """The shape's own largest stored vertex/edge/face tolerance."""
    return _query(3, shape)[0]


def check_valid(shape):
    """Stock BRepAlgoAPI_Check validity (self-intersection and small edges)."""
    return _query(9, shape)[0] == 1.0


# Fixtures: public primitives and recipe data only.

def parent_recipe(scale=1.0, transform=None):
    """Box 20x10x33.8393, edge 4 filleted, then edge 13 filleted (recipe data)."""
    recipe = {"kind": "fillet", "size": scale, "edges": [13],
              "a": {"kind": "fillet", "size": scale, "edges": [4],
                    "a": {"kind": "box", "dx": 20.0 * scale, "dy": 10.0 * scale,
                          "dz": 33.8393 * scale}}}
    if transform is not None:
        recipe["xform"] = transform
    return recipe


def move_recipe(parent, shape, kind, index, vector, index_hint=None):
    """A ``local_move`` recipe; the target signature is persisted recipe data only."""
    return {"kind": "local_move", "a": parent, "component": kind,
            "index": index if index_hint is None else index_hint,
            "vector": list(vector),
            "target": ob.local_subobject_signature(shape, kind, index)}


def translated_sphere(center, radius):
    """A downstream-boolean cutter: a sphere primitive moved to `center`."""
    return ob.transform(ob.from_recipe({"kind": "sphere", "radius": radius}),
                        [1.0, 0.0, 0.0, center[0], 0.0, 1.0, 0.0, center[1],
                         0.0, 0.0, 1.0, center[2], 0.0, 0.0, 0.0, 1.0])
