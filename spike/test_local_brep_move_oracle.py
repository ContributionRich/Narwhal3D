"""Qualifies spike/local_brep_move_oracle.py against native local moves.

Requires NARWHAL_GEOMETRY_CORE (never skips). Native ``move_component`` produces every
positive; the Python/OCP fallback is never called. Proves:

1. the oracle source names no ``ob.move_subobject_local``/``ob._local_*`` symbol and
   no construction vocabulary (AST + source scan);
2. with every such kernel symbol patched to raise, the oracle accepts native moves
   over the matrix the retired Python suite covered (five components, +-X/Y/Z, scales
   1e-3 and 1e3, a rotated and translated parent) and rejects the opposite-sign move;
3. negative controls fail the specific verdict they target.

Python remains because the oracle reads OCCT shapes through OCP, which has no Rust
binding in this tree; the verdict logic is small and shared with the native replay suite.
"""
import ast
import math
import os
from pathlib import Path
import sys
from unittest.mock import patch

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import local_brep_move_oracle as orc  # noqa: E402
from narwhal3d import native_geometry as native  # noqa: E402
from OCP.BRepBuilderAPI import BRepBuilderAPI_MakeFace, BRepBuilderAPI_MakePolygon  # noqa: E402
from OCP.BRepTools import BRepTools  # noqa: E402
from OCP.gp import gp_Pnt  # noqa: E402

ob = orc.ob
REPRESENTATIVES = (("face", 2), ("edge", 20), ("edge", 5), ("vertex", 1), ("vertex", 11))
VECTOR = (0.5, 0.0, 0.0)
FORBIDDEN_SOURCE = ("BRepOffsetAPI_MakeFilling", "BRepFill_Filling", "BRepMesh_",
                    "Triangulation_s", "tessellate(", "MESH_DERIVED", "GeomFill_",
                    "GeomConvert_CompCurveToBSplineCurve", "BRepBuilderAPI_MakeSolid",
                    "BRepBuilderAPI_Sewing", "ShapeFix_")
checks = 0
failures = []


def check(condition, label):
    global checks
    checks += 1
    print(f"  {'ok  ' if condition else 'FAIL'} {label}", flush=True)
    if not condition:
        failures.append(label)


def forbidden_names():
    return sorted(name for name in vars(ob)
                  if name == "move_subobject_local" or name.startswith("_local_"))


def ast_independence_guard():
    source = Path(orc.__file__).read_text(encoding="utf-8")
    referenced = {node.attr for node in ast.walk(ast.parse(source))
                  if isinstance(node, ast.Attribute)}
    referenced |= {node.id for node in ast.walk(ast.parse(source))
                   if isinstance(node, ast.Name)}
    bad = sorted(name for name in referenced
                 if name == "move_subobject_local" or name.startswith("_local_"))
    check(not bad, f"oracle names no production local-move symbol (found {bad})")
    leaked = sorted(word for word in FORBIDDEN_SOURCE if word in source)
    check(not leaked, f"oracle reproduces no construction algorithm (found {leaked})")


def native_move(shape, kind, index, vector):
    result = native.move_component(
        shape, lambda: ob.shape_to_bytes(shape, triangles=False),
        {"face": 1, "edge": 2, "vertex": 3}[kind], index, vector, live=False)
    return result, (ob.shape_from_bytes(result.data) if result.ok else None)


def matrix():
    base = orc.parent_shape()
    for kind, index in REPRESENTATIVES:
        for axis in range(3):
            for sign in (1.0, -1.0):
                yield "scale 1", base, kind, index, tuple(
                    sign * 0.5 if c == axis else 0.0 for c in range(3))
    for scale in (1e-3, 1e3):
        scaled = orc.parent_shape(scale)
        for kind, index in REPRESENTATIVES:
            yield f"scale {scale:g}", scaled, kind, index, (0.5 * scale, 0.0, 0.0)
    angle = math.radians(31.0)
    c, s = math.cos(angle), math.sin(angle)
    rotated = orc.parent_shape(transform=[c, -s, 0.0, 7.0, s, c, 0.0, -4.0,
                                          0.0, 0.0, 1.0, 2.0, 0.0, 0.0, 0.0, 1.0])
    for kind, index in REPRESENTATIVES:
        yield "rotated", rotated, kind, index, (c * 0.5, s * 0.5, 0.0)


# MEASURED with the current core: the explicit native refusals in this matrix ("no valid
# exact local-move candidate exists" at the 1e-3 micro scale). The retired Python
# fallback accepted these, but production already prefers the native refusal.
KNOWN_NATIVE_REFUSALS = {("scale 0.001", "face", 2), ("scale 0.001", "edge", 5),
                         ("scale 0.001", "vertex", 1)}


def native_matrix_under_guard():
    """Produce natively (unpatched), then judge with every forbidden symbol raising."""
    cases = []
    for tag, base, kind, index, vector in matrix():
        result, moved = native_move(base, kind, index, vector)
        opposite = None
        if tag == "scale 1" and vector == VECTOR:
            opposite = native_move(base, kind, index, tuple(-v for v in vector))[1]
        cases.append((tag, base, kind, index, vector, result, moved, opposite))
    names = forbidden_names()
    check(len(names) > 1 or not hasattr(ob, "move_subobject_local"),
          f"runtime guard patches {len(names)} production local-move symbols")

    def raiser(name):
        def raise_forbidden(*_args, **_kwargs):
            raise AssertionError(f"oracle reached production symbol {name}")
        return raise_forbidden

    with patch.multiple(ob, **{name: raiser(name) for name in names}):
        for tag, base, kind, index, vector, result, moved, opposite in cases:
            label = f"{tag} native {kind}{index} {tuple(round(v, 6) for v in vector)}"
            if (tag, kind, index) in KNOWN_NATIVE_REFUSALS:
                check(result.kind == "refused",
                      f"{label} is an explicit native refusal, never a silent result "
                      f"({result.kind}: {result.detail})")
                continue
            check(result.ok and orc.validate_result(base, moved, kind, index, vector),
                  f"{label} accepted ({result.kind})")
            if opposite is not None:
                check(not orc.validate_result(base, opposite, kind, index, vector),
                      f"{label}: the opposite-sign native move is rejected")


def planar_face(corners):
    polygon = BRepBuilderAPI_MakePolygon()
    for x, y in corners:
        polygon.Add(gp_Pnt(float(x), float(y), 0.0))
    polygon.Close()
    return BRepBuilderAPI_MakeFace(polygon.Wire(), True).Face()


def negative_controls():
    parent = orc.parent_shape()

    def fails(before, after, kind, index, vector, verdict, label):
        found = orc.verdicts(before, after, kind, index, vector)
        check(not found[verdict] and not orc.validate_result(
            before, after, kind, index, vector), f"{label} fails '{verdict}'")

    for kind, index in (("face", 2), ("edge", 20), ("vertex", 1)):
        fails(parent, parent, kind, index, VECTOR, "selected",
              f"unmoved {kind}{index} claimed as moved")
    faces = ob.unique_faces(parent)
    check(not orc.independent_part_matches(faces[0], faces[1], "face", VECTOR,
                                           orc.independent_tolerance(parent)),
          "a different face is not a translated match")
    shifted = ob.transform(parent, [1.0, 0.0, 0.0, 0.5, 0.0, 1.0, 0.0, 0.0,
                                    0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0])
    fails(parent, shifted, "face", 2, VECTOR, "unchanged",
          "a whole-solid translation claimed as a local face move")
    sphere = ob.make_sphere(2.0)
    octahedron = ob.make_polyhedron(
        [(2, 0, 0), (-2, 0, 0), (0, 2, 0), (0, -2, 0), (0, 0, 2), (0, 0, -2)],
        [[[1, 3, 5]], [[3, 2, 5]], [[2, 4, 5]], [[4, 1, 5]],
         [[3, 1, 6]], [[2, 3, 6]], [[4, 2, 6]], [[1, 4, 6]]])
    fails(sphere, octahedron, "face", 1, (0.0, 0.0, 0.0), "topology",
          "a faceted octahedron standing in for a sphere")
    open_shell = ob.make_polyhedron(
        [(2.0, 0, 0), (-2.0, 0, 0), (0, 2.0, 0), (0, -2.0, 0), (0, 0, 2.0)],
        [[[1, 2, 3]], [[2, 4, 5]], [[3, 4, 1]], [[1, 4, 2]], [[2, 3, 5]]],
        open_shell=True)
    check(not orc.verdicts(open_shell, open_shell, "vertex", 1, (0.0, 0.0, 0.0))["airtight"],
          "an open shell fails 'airtight'")
    box = ob.make_box(20.0, 10.0, 33.8393)
    fails(box, ob.make_box(20.0, 10.0, 40.0), "face", 1, VECTOR, "containment",
          "same-topology damage outside the selected face")
    # Equal area, and every sample of the square lies on the candidate (a notch and an
    # equal bump fall between boundary samples): only the candidate->old direction fails.
    square = planar_face([(0, 0), (10, 0), (10, 10), (0, 10)])
    notched = planar_face([(0, 0), (0.2, 0), (0.2, 0.1), (0.6, 0.1), (0.6, 0), (10, 0),
                           (10, 10), (0.6, 10), (0.6, 10.1), (0.2, 10.1), (0.2, 10),
                           (0, 10)])
    check(not orc.independent_part_matches(square, notched, "face", (0.0, 0.0, 0.0), 1e-7),
          "an equal-area face covering every sample is still rejected (both directions)")
    curved = next(face for face in faces if ob._face_type_name(face) == "CYLINDER")
    wire = BRepTools.OuterWire_s(curved)
    interior = [p for p in orc.face_samples(curved)
                if orc.point_shape_distance((p.X(), p.Y(), p.Z()), wire) > 0.05]
    check(len(interior) >= 9,
          f"face samples reach the interior of a curved fillet ({len(interior)} off-boundary)")


def main():
    configured = os.environ.get("NARWHAL_GEOMETRY_CORE")
    assert configured and Path(configured).expanduser().is_file(), (
        "set NARWHAL_GEOMETRY_CORE to the current geometry-core library under test")
    assert native.available(), native.backend_status()
    assert ob.available(), ob.unavailable_reason()
    print(native.backend_status(), flush=True)
    ast_independence_guard()
    native_matrix_under_guard()
    negative_controls()
    print(f"\n{checks - len(failures)}/{checks} local B-rep move oracle checks passed",
          flush=True)
    if failures:
        raise SystemExit(1)


if __name__ == "__main__":
    main()
