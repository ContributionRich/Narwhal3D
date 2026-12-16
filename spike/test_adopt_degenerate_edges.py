"""Adoption of foreign breps that carry SUB-TOLERANCE edges.

MEASURED on real imported files: closed solids were declined because an edge whose whole
curve fits in a box smaller than the file tolerance either could not be built at all (a
degree-1 edge with coincident poles and a 2e-15 knot span: "Poles and degree mismatch")
or was sewn apart from its twin, leaving the solid open. `shape_from_brep_data` now
collapses such edges to the point they are -- only when the brep would otherwise fail --
and every face stays the exact surface it was.

The fixture is a unit cube built here as raw brep data (bilinear planar faces), with a
micro edge inserted at one corner, shared by the two faces on either side of a box edge.
"""
import importlib.util
import os
import sys
import types

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
pkg = types.ModuleType("narwhal3d")
pkg.__path__ = [os.path.join(ROOT, "narwhal3d")]
sys.modules["narwhal3d"] = pkg
from narwhal3d.kernel import occt_backend as ob  # noqa: E402

checks = 0
failures = []


def check(cond, label):
    global checks
    checks += 1
    print(f"  {'ok  ' if cond else 'FAIL'} {label}")
    if not cond:
        failures.append(label)


if not ob.available():
    print(f"  skip  needs OCCT ({ob.unavailable_reason()})")
    sys.exit(0)

V = {name: (float(x), float(y), float(z)) for name, (x, y, z) in {
    "a": (0, 0, 0), "b": (1, 0, 0), "c": (1, 1, 0), "d": (0, 1, 0),
    "e": (0, 0, 1), "f": (1, 0, 1), "g": (1, 1, 1), "h": (0, 1, 1)}.items()}
# counter-clockwise seen from OUTSIDE, so u x v points out
FACES = ["adcb", "efgh", "abfe", "bcgf", "cdhg", "daeh"]


def line(p, q, knots=(0.0, 1.0)):
    return {"ctype": "nurbs", "degree": 1, "poles": [list(p), list(q)],
            "weights": [1.0, 1.0], "knots": list(knots), "periodic": False}


def cube(micro=None, corner="b", side=("a", "b")):
    """Cube brep data; `micro` (an edge dict) is inserted at `corner` in the two faces
    sharing the box edge `side` (which ends at `corner`)."""
    edges, index = [], {}

    def edge(p, q):
        key = tuple(sorted((p, q)))
        if key not in index:
            index[key] = len(edges)
            edges.append(line(V[key[0]], V[key[1]]))
        return index[key], (p, q) != key

    micro_index = None
    if micro is not None:
        micro_index = len(edges)
        edges.append(micro)
    faces = []
    for quad in FACES:
        p0, p1, p2, p3 = (V[n] for n in quad)
        trims = []
        for k in range(4):
            p, q = quad[k], quad[(k + 1) % 4]
            trims.append(list(edge(p, q)))
            if micro_index is not None and {p, q} == set(side) and q == corner:
                trims.append([micro_index, False])      # runs out of the corner
            elif micro_index is not None and {p, q} == set(side) and p == corner:
                trims.insert(len(trims) - 1, [micro_index, True])   # runs into it
        faces.append({"surface": {"degree_u": 1, "degree_v": 1,
                                  "poles": [[list(p0), list(p3)], [list(p1), list(p2)]],
                                  "weights": [[1.0, 1.0], [1.0, 1.0]],
                                  "knots_u": [0.0, 1.0], "knots_v": [0.0, 1.0]},
                      "reversed": False, "loops": [{"outer": True, "trims": trims}]})
    return {"edges": edges, "faces": faces}


def convert(data, tol):
    report = {}
    try:
        shape = ob.shape_from_brep_data(data, sew_tolerance=tol, report=report)
    except ob.KernelError as e:
        return None, report, str(e)
    return shape, report, None


def exact_unit_cube(shape, report, label):
    check(shape is not None and report.get("airtight") is True,
          f"{label}: converts to an airtight solid")
    if shape is None or not report.get("airtight"):
        return
    check(abs(ob.volume(shape) - 1.0) < 1e-9, f"{label}: volume is exactly 1")
    kinds = ob.face_types(shape) if hasattr(ob, "face_types") else None
    if kinds is not None:
        check(kinds == {"PLANE": 6}, f"{label}: faces stay 6 exact planes ({kinds})")


print("-- a plain cube converts without collapsing anything --")
shape, report, err = convert(cube(), 1e-3)
exact_unit_cube(shape, report, "plain cube")
check(report.get("collapsed_edges") == 0, "plain cube: no edge collapsed")

print("-- class 1: a zero-span micro edge OCCT cannot build  --")
t = 0.1570796326794928
zero_span = line(V["b"], V["b"], knots=(t, t + 1.9e-15))
shape, report, err = convert(cube(zero_span), 1e-3)
check(err is None, f"zero-span micro edge: no KernelError ({err})")
exact_unit_cube(shape, report, "zero-span micro edge")
check(report.get("collapsed_edges") == 1, "zero-span micro edge: exactly one edge collapsed")

print("-- class 2: a buildable sub-tolerance edge that sews apart --")
# the owner-file shape: a degree-2 arc 1e-5 long over a 4.5e-6 knot span, file tol 0.01,
# running along the neighbouring box edge (b -> f). MEASURED: kept, it sews to an open
# shell (not airtight) at every length 1e-5..9e-3.
k0, k1 = 63.000004489731495, 63.00000901056727
short = {"ctype": "nurbs", "degree": 2,
         "poles": [[1.0, 0.0, 0.0], [1.0, 0.0, 5e-6], [1.0, 0.0, 1e-5]],
         "weights": [1.0, 1.0, 1.0], "knots": [k0, k0, k1, k1], "periodic": False}
shape, report, err = convert(cube(short), 1e-2)
check(err is None, f"1e-5 arc at tol 0.01: no KernelError ({err})")
exact_unit_cube(shape, report, "1e-5 arc at tol 0.01")
check(report.get("collapsed_edges") == 1, "1e-5 arc at tol 0.01: exactly one edge collapsed")

print("-- class 3: a real edge with a point-sized knot tail OCCT cannot build --")
tailed = cube()
bc = next(i for i, c in enumerate(tailed["edges"])
          if c["poles"] == [list(V["b"]), list(V["c"])])
b, c = list(V["b"]), list(V["c"])
mid = [1.0, 0.5, 0.0]
tailed["edges"][bc] = {"ctype": "nurbs", "degree": 2, "poles": [b, mid, c, c, c],
                       "weights": [1.0] * 5, "periodic": False,
                       "knots": [0.0, 0.0, 1.0, 1.0, 1.0 + 1e-16, 1.0 + 2.2e-16]}
shape, report, err = convert(tailed, 1e-3)
check(err is None, f"knot-tail edge: no KernelError ({err})")
exact_unit_cube(shape, report, "knot-tail edge")
check(report.get("collapsed_edges") == 0, "knot-tail edge: cut, not collapsed")

headed = cube()
headed["edges"][bc] = {"ctype": "nurbs", "degree": 2, "poles": [b, b, b, mid, c],
                       "weights": [1.0] * 5, "periodic": False,
                       "knots": [-2.2e-16, -1e-16, 0.0, 0.0, 1.0, 1.0]}
shape, report, err = convert(headed, 1e-3)
check(err is None, f"knot-head edge: no KernelError ({err})")
exact_unit_cube(shape, report, "knot-head edge")

print("-- an OPEN shell keeps its micro edge: collapsing is for closing a solid only --")
open_box = cube(short)
open_box["faces"] = [fd for fd, quad in zip(open_box["faces"], FACES) if quad != "efgh"]
shape, report, err = convert(open_box, 1e-2)
check(err is None and report.get("airtight") is False, f"open box stays an open shell ({err})")
check(report.get("collapsed_edges") == 0, "open box: nothing collapsed "
      f"(collapsed {report.get('collapsed_edges')})")

print("-- an edge LONGER than the tolerance is never collapsed --")
long_edge = line(V["b"], (1.0, 0.0, 4e-3))     # sews open, yet must not be collapsed
shape, report, err = convert(cube(long_edge), 1e-3)
check(report.get("collapsed_edges", 0) == 0,
      f"4e-3 edge at tol 1e-3 is kept (collapsed {report.get('collapsed_edges')})")

print("-- a whole face smaller than the tolerance keeps its loop (open shell) --")
s = 5e-4
tiny = {"edges": [line((0, 0, 0), (s, 0, 0)), line((s, 0, 0), (s, s, 0)),
                  line((s, s, 0), (0, s, 0)), line((0, s, 0), (0, 0, 0))],
        "faces": [{"surface": {"degree_u": 1, "degree_v": 1,
                               "poles": [[[0, 0, 0], [0, s, 0]], [[s, 0, 0], [s, s, 0]]],
                               "weights": [[1.0, 1.0], [1.0, 1.0]],
                               "knots_u": [0.0, 1.0], "knots_v": [0.0, 1.0]},
                   "reversed": False,
                   "loops": [{"outer": True, "trims": [[0, False], [1, False],
                                                       [2, False], [3, False]]}]}]}
shape, report, err = convert(tiny, 1e-3)
check(err is None and shape is not None, f"tiny face converts ({err})")
check(report.get("collapsed_edges") == 0, "tiny face: its edges are not collapsed")
check(shape is not None and ob.is_valid(shape), "tiny face: the kernel checker accepts it")

print(f"\n{checks - len(failures)}/{checks} checks passed")
sys.exit(1 if failures else 0)
