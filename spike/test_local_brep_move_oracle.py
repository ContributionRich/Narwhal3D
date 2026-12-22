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
import json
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
from OCP.BRepAdaptor import BRepAdaptor_Surface  # noqa: E402
from OCP.GeomAbs import GeomAbs_BSplineSurface, GeomAbs_Cylinder  # noqa: E402
from OCP.TopAbs import TopAbs_EDGE  # noqa: E402
from OCP.TopoDS import TopoDS  # noqa: E402
from OCP.gp import gp_Pnt, gp_Vec  # noqa: E402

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
    faces = [orc.ocp(face) for face in ob.unique_faces(parent)]
    check(not orc.independent_part_matches(faces[0], faces[1], "face", VECTOR,
                                           orc.independent_tolerance(parent)),
          "a different face is not a translated match")
    shifted = ob.transform(parent, [1.0, 0.0, 0.0, 0.5, 0.0, 1.0, 0.0, 0.0,
                                    0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0])
    fails(parent, shifted, "face", 2, VECTOR, "unchanged",
          "a whole-solid translation claimed as a local face move")
    sphere = ob.from_recipe({"kind": "sphere", "radius": 2.0})
    octahedron = ob.from_recipe({"kind": "polyhedron", "vertices": [
        [2, 0, 0], [-2, 0, 0], [0, 2, 0], [0, -2, 0], [0, 0, 2], [0, 0, -2]], "faces": [
        [[1, 3, 5]], [[3, 2, 5]], [[2, 4, 5]], [[4, 1, 5]],
        [[3, 1, 6]], [[2, 3, 6]], [[4, 2, 6]], [[1, 4, 6]]]})
    fails(sphere, octahedron, "face", 1, (0.0, 0.0, 0.0), "topology",
          "a faceted octahedron standing in for a sphere")
    open_shell = ob.from_recipe({"kind": "polyhedron", "open": True, "vertices": [
        [2.0, 0, 0], [-2.0, 0, 0], [0, 2.0, 0], [0, -2.0, 0], [0, 0, 2.0]], "faces": [
        [[1, 2, 3]], [[2, 4, 5]], [[3, 4, 1]], [[1, 4, 2]], [[2, 3, 5]]]})
    check(not orc.verdicts(open_shell, open_shell, "vertex", 1, (0.0, 0.0, 0.0))["airtight"],
          "an open shell fails 'airtight'")
    box = ob.from_recipe({"kind": "box", "dx": 20.0, "dy": 10.0, "dz": 33.8393})
    fails(box, ob.from_recipe({"kind": "box", "dx": 20.0, "dy": 10.0, "dz": 40.0}), "face", 1, VECTOR, "containment",
          "same-topology damage outside the selected face")
    # Equal area, and every sample of the square lies on the candidate (a notch and an
    # equal bump fall between boundary samples): only the candidate->old direction fails.
    square = planar_face([(0, 0), (10, 0), (10, 10), (0, 10)])
    notched = planar_face([(0, 0), (0.2, 0), (0.2, 0.1), (0.6, 0.1), (0.6, 0), (10, 0),
                           (10, 10), (0.6, 10), (0.6, 10.1), (0.2, 10.1), (0.2, 10),
                           (0, 10)])
    check(not orc.independent_part_matches(square, notched, "face", (0.0, 0.0, 0.0), 1e-7),
          "an equal-area face covering every sample is still rejected (both directions)")
    curved = next(face for face in faces
                  if BRepAdaptor_Surface(face).GetType() == GeomAbs_Cylinder)
    wire = BRepTools.OuterWire_s(curved)
    interior = [p for p in orc.face_samples(curved)
                if orc.point_shape_distance((p.X(), p.Y(), p.Z()), wire) > 0.05]
    check(len(interior) >= 9,
          f"face samples reach the interior of a curved fillet ({len(interior)} off-boundary)")


# MEASURED: identical for native and the retired Python fallback. A move reports the
# continuity it loses instead of claiming G1 preservation.
CONTINUITY_AFTER_X = {("face", 2): {"C0": 18, "C1": 1, "G1": 2},
                      ("edge", 20): {"C0": 13, "C1": 1, "G1": 7},
                      ("edge", 5): {"C0": 19, "G1": 2},
                      ("vertex", 1): {"C0": 17, "G1": 4},
                      ("vertex", 11): {"C0": 13, "C1": 1, "G1": 7}}
NORMAL_JUMP_LIMIT = 2e-6  # radians; the retired fallback's composite smoothness bound


def knot_normal_jumps(surface):
    """Normal-angle jump across every interior knot of full multiplicity (C0 lines)."""
    u0, u1, v0, v1 = surface.Bounds()
    jumps = []
    for axis in (0, 1):
        degree, count = ((surface.UDegree(), surface.NbUKnots()) if axis == 0 else
                         (surface.VDegree(), surface.NbVKnots()))
        knot = surface.UKnot if axis == 0 else surface.VKnot
        multiplicity = surface.UMultiplicity if axis == 0 else surface.VMultiplicity
        for index in range(2, count):
            if multiplicity(index) < degree:
                continue
            value = knot(index)
            delta = min(value - knot(index - 1), knot(index + 1) - value) * 1e-6
            for sample in range(1, 10):
                cross = (v0 + (v1 - v0) * sample / 10.0 if axis == 0 else
                         u0 + (u1 - u0) * sample / 10.0)
                normals = []
                for side in (-1.0, 1.0):
                    u, v = ((value + side * delta, cross) if axis == 0 else
                            (cross, value + side * delta))
                    p, du, dv = gp_Pnt(), gp_Vec(), gp_Vec()
                    surface.D1(u, v, p, du, dv)
                    normals.append(du.Crossed(dv).Normalized())
                jumps.append(math.acos(max(-1.0, min(1.0, normals[0].Dot(normals[1])))))
    return jumps


def native_contract():
    """Assertions carried over from the retired Python move suite, now on native results."""
    base = orc.parent_shape()
    check(ob.is_airtight(base) and ob.face_types(base) == {"PLANE": 6, "CYLINDER": 3, "SPHERE": 1}
          and ob.local_continuity_report(base) == {"C0": 12, "G1": 9},
          "owner solid: airtight, exact analytic faces, explicit continuity baseline")
    measured_jumps = []
    for kind, index in REPRESENTATIVES:
        signature = ob.local_subobject_signature(base, kind, index)
        check(json.loads(json.dumps(signature)) == signature, f"{kind}{index} signature is JSON-safe")
        moved = native_move(base, kind, index, VECTOR)[1]
        report = ob.local_continuity_report(moved)
        check(report == CONTINUITY_AFTER_X[(kind, index)],
              f"{kind}{index} continuity loss is explicit ({report})")
        vectors = ((VECTOR, (-0.5, 0.0, 0.0), (0.0, 0.0, 0.5), (0.0, 0.0, -0.5))
                   if (kind, index) in (("edge", 20), ("vertex", 11)) else (VECTOR,))
        for vector in vectors:
            moved = native_move(base, kind, index, vector)[1]
            jumps = [jump for face in ob.unique_faces(moved)
                     if BRepAdaptor_Surface(orc.ocp(face)).GetType() == GeomAbs_BSplineSurface
                     for jump in knot_normal_jumps(BRepAdaptor_Surface(orc.ocp(face)).BSpline())]
            measured_jumps.extend(jumps)
            check(all(jump <= NORMAL_JUMP_LIMIT for jump in jumps),
                  f"{kind}{index} {vector}: no interior knot crease in a rebuilt face "
                  f"(max {max(jumps, default=0.0):.2e} rad)")
    check(measured_jumps, f"knot smoothness was actually measured ({len(measured_jumps)} samples)")
    for vector in ((0.0, 0.5, 0.0), (0.0, -0.5, 0.0)):
        report = ob.local_continuity_report(native_move(base, "face", 2, vector)[1])
        check(report == {"C0": 17, "C1": 2, "G1": 2},
              f"face2 {vector} accepts its measured crease explicitly ({report})")
    check(ob.local_subobject_signature(base, "face", 6)["adjacency"]["degenerated"] == 1,
          "owner sphere patch records one unchanged zero-length pole boundary")
    result = native_move(base, "vertex", 8, VECTOR)[0]
    check(result.kind == "refused", f"vertex8 (changed degenerate pole) refuses: {result.detail}")
    cylinder = ob.from_recipe({"kind": "cylinder", "radius": 2.0, "height": 5.0})
    cap = next(i for i, face in enumerate(ob.unique_faces(cylinder), 1)
               if ob.face_plane(face) is not None)
    moved = native_move(cylinder, "face", cap, (0.0, 0.0, 0.5))[1]
    check(moved is not None and orc.validate_result(cylinder, moved, "face", cap, (0.0, 0.0, 0.5))
          and ob.face_types(moved) == {"CYLINDER": 1, "PLANE": 2}
          and abs(ob.volume(moved) - ob.volume(cylinder) - math.pi * 4.0 * 0.5) <= 1e-9,
          "a cylinder cap moves exactly along the axis (the retired fallback refused it)")
    box = ob.from_recipe({"kind": "box", "dx": 4.0, "dy": 3.0, "dz": 2.0})
    # Production's native unique_* must follow the oracle's own TopExp::MapShapes order,
    # part for part: the same vertex points, edge and face centroids, in the same order.
    filleted = ob.from_recipe({"kind": "fillet", "a": {"kind": "box", "dx": 4.0, "dy": 3.0,
                                                        "dz": 2.0}, "edges": [1, 2], "size": 0.4})
    for label, solid in (("box", box), ("filleted box", filleted)):
        own_faces, own_edges, own_vertices = orc.topology(solid)
        same = ([orc.point(orc.ocp(v)) for v in ob._unique_vertices(solid)]
                == [orc.point(v) for v in own_vertices]
                and [ob.tight_bbox(e) for e in ob._unique_edges(solid)]
                == [ob.tight_bbox(orc.native(e)) for e in own_edges]
                and [ob.surface_centroid(f) for f in ob.unique_faces(solid)]
                == [ob.surface_centroid(orc.native(f)) for f in own_faces])
        check(same, f"{label}: native unique faces/edges/vertices follow the MapShapes order")
        edges_of_1 = ob.incident_ids(solid, "face", 1, "edge")
        own = [next(i for i, e in enumerate(own_edges, 1) if e.IsSame(child))
               for child in orc._children(own_faces[0], TopAbs_EDGE, TopoDS.Edge)]
        check(edges_of_1 == own, f"{label}: incident_ids gives face 1's edges as OCCT walks them")
    for label, solid in (("box", box),
                         ("mirrored box", ob.transform(box, [-1, 0, 0, 0, 0, 1, 0, 0,
                                                             0, 0, 1, 0, 0, 0, 0, 1]))):
        lo, hi = ob.tight_bbox(solid)
        centre = [(a + b) / 2.0 for a, b in zip(lo, hi)]
        outward = []
        for face in ob.unique_faces(solid):
            normal = ob.face_plane(face)[3]
            at = ob.surface_centroid(face)
            outward.append(sum(n * (p - c) for n, p, c in zip(normal, at, centre)) > 0.0)
        # Half of a box's mapped faces are REVERSED, and a mirror makes every plane
        # left-handed: face_plane must still give the outward normal on all six.
        check(outward == [True] * 6, f"{label}: face_plane normals all point outward ({outward})")
    for scale in (1e-3, 1.0, 1e3):
        tolerances = ob._local_tolerances(orc.parent_shape(scale))
        check(0.0 < tolerances["compare"] < tolerances["build"] <= tolerances["sew"],
              f"scale {scale:g} derives ordered compare/build/sew tolerances")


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
    native_contract()
    print(f"\n{checks - len(failures)}/{checks} local B-rep move oracle checks passed",
          flush=True)
    if failures:
        raise SystemExit(1)


if __name__ == "__main__":
    main()
