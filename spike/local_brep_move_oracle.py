"""Acceptance oracle for exact topology-local B-rep movement.

Judges a moved solid against its parent WITHOUT the production local-move
construction: it never calls ``ob.move_subobject_local`` or any ``ob._local_*``
helper (test_local_brep_move_oracle.py enforces this by AST and by patching those
symbols to raise). It reads shapes through OCP and the general kernel reads
(airtightness, volume, face types, unique topology maps) that stay after the Python
local-move fallback is retired, so native moves remain judged by Python code that
shares nothing with the C++ producer or with that fallback.

Limits, stated precisely:

* Geometric correspondence is a FINITE SAMPLE test, checked in both directions with
  point-to-shape distance: 25 points per edge; for a face, a 9x9 UV grid kept where
  the face classifier says IN, plus 13 points per boundary edge. It is not a
  Hausdorff bound. A deviation that vanishes at every sample point passes, so the
  oracle cannot reject every possible faceted or approximate surface; it rejects
  the ones whose departure at a sample exceeds the tolerance (the qualification
  suite's negative controls), and the face-type/degree checks below catch the rest
  of the controls.
* Topology counts, airtightness, BRep validity, the face-type whitelist and
  BSpline degrees are OCCT reads, not samples. Volume, area and length are OCCT
  numerical integrations, not symbolic values.
* Edge families use OCCT ``GeomConvert_CurveToAnaCurve`` with a fixed absolute gap
  of ``Precision::PConfusion`` (1e-9). That family test is only a prefilter: a
  misclassification can add a rejection (a false RED, likelier at large
  coordinates) but never an acceptance, which still needs the sampled match.

Indices are 1-based in the kernel's unique-shape-map order (``ob.unique_faces``,
``ob._unique_edges``, ``ob._unique_vertices``), the same order the native core uses.
"""
import io
import math
import os
import sys
import types

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
if "narwhal3d" not in sys.modules:
    pkg = types.ModuleType("narwhal3d")
    pkg.__path__ = [os.path.join(ROOT, "narwhal3d")]
    sys.modules["narwhal3d"] = pkg

from narwhal3d.kernel import occt_backend as ob  # noqa: E402
from OCP.BRep import BRep_Tool  # noqa: E402
from OCP.BinTools import BinTools  # noqa: E402
from OCP.BRepAlgoAPI import BRepAlgoAPI_Check  # noqa: E402
from OCP.BRepAdaptor import BRepAdaptor_Curve, BRepAdaptor_Surface  # noqa: E402
from OCP.BRepBuilderAPI import BRepBuilderAPI_MakeVertex  # noqa: E402
from OCP.BRepClass import BRepClass_FaceClassifier  # noqa: E402
from OCP.BRepExtrema import BRepExtrema_DistShapeShape  # noqa: E402
from OCP.BRepGProp import BRepGProp  # noqa: E402
from OCP.BRepTools import BRepTools  # noqa: E402
from OCP.Geom import Geom_TrimmedCurve  # noqa: E402
from OCP.GeomAbs import (  # noqa: E402
    GeomAbs_BSplineCurve, GeomAbs_BSplineSurface, GeomAbs_Circle, GeomAbs_Ellipse,
    GeomAbs_Line)
from OCP.GeomConvert import GeomConvert_CurveToAnaCurve  # noqa: E402
from OCP.GProp import GProp_GProps  # noqa: E402
from OCP.Precision import Precision  # noqa: E402
from OCP.TopAbs import TopAbs_EDGE, TopAbs_FACE, TopAbs_IN, TopAbs_VERTEX  # noqa: E402
from OCP.TopExp import TopExp, TopExp_Explorer  # noqa: E402
from OCP.collections import (  # noqa: E402
    IndexedMap_TopoDS_Shape_TopTools_ShapeMapHasher as _ShapeMap)
from OCP.TopoDS import TopoDS, TopoDS_Shape  # noqa: E402
from OCP.gp import gp_Pnt, gp_Pnt2d  # noqa: E402


def ocp(shape):
    """The oracle's own OCP copy of a kernel shape. The kernel hands back native shape
    values (K1), so the independent OCP reads start from its exact BinTools bytes."""
    if isinstance(shape, TopoDS_Shape):
        return shape
    copy = TopoDS_Shape()
    BinTools.Read_s(copy, io.BytesIO(ob.shape_to_bytes(shape, triangles=False)))
    cast = {TopAbs_FACE: TopoDS.Face, TopAbs_EDGE: TopoDS.Edge,
            TopAbs_VERTEX: TopoDS.Vertex}.get(copy.ShapeType())
    return cast(copy) if cast else copy


def native(shape):
    """A native kernel value for an OCP shape the oracle built (the reverse of `ocp`)."""
    stream = io.BytesIO()
    BinTools.Write_s(shape, stream)
    return ob.shape_from_bytes(stream.getvalue())


def distance(a, b):
    return math.sqrt(sum((float(x) - float(y)) ** 2 for x, y in zip(a, b)))


def add(point, vector):
    return tuple(float(point[i]) + float(vector[i]) for i in range(3))


def point(vertex):
    value = BRep_Tool.Pnt_s(vertex)
    return value.X(), value.Y(), value.Z()


def independent_tolerance(shape):
    """Comparison bound: 128 ULPs of the largest coordinate, floored at 1e-9."""
    low, high = ob.tight_bbox(shape)
    coordinate = max(1.0, *(abs(value) for value in low + high))
    return max(1e-9, 128.0 * math.ulp(coordinate))


def stored_tolerance(shape):
    """The shape's own largest stored vertex/edge/face tolerance."""
    shape = ocp(shape)
    return max(BRep_Tool.MaxTolerance_s(shape, kind)
               for kind in (TopAbs_VERTEX, TopAbs_EDGE, TopAbs_FACE))


def _unique(shape, kind, cast):
    found = _ShapeMap()
    TopExp.MapShapes_s(ocp(shape), kind, found)
    return [cast(found.FindKey(i)) for i in range(1, found.Extent() + 1)]


def topology(shape):
    """The oracle's OWN unique-shape maps (TopExp::MapShapes, the order production ids use):
    the parts share topology with `shape`, so `IsSame` relates them. Production's
    `unique_faces` hands back independent copies and is not used here. One OCP copy
    serves all three maps so their parts share topology."""
    shape = ocp(shape)
    return (_unique(shape, TopAbs_FACE, TopoDS.Face), _unique(shape, TopAbs_EDGE, TopoDS.Edge),
            _unique(shape, TopAbs_VERTEX, TopoDS.Vertex))


def topology_counts(shape):
    return tuple(len(parts) for parts in topology(shape))


def curve_family(edge):
    """LINE/CIRCLE/ELLIPSE even when stored as a BSpline; DEGENERATED; else the
    adaptor type. A prefilter only (see the module docstring)."""
    if BRep_Tool.Degenerated_s(edge):
        return "DEGENERATED"
    adaptor = BRepAdaptor_Curve(edge)
    if adaptor.GetType() != GeomAbs_BSplineCurve:
        return str(adaptor.GetType()).split("_")[-1].upper()
    first, last = adaptor.FirstParameter(), adaptor.LastParameter()
    curve = BRep_Tool.Curve_s(edge, first, last)
    if curve is None:
        return "BSPLINECURVE"
    trimmed = Geom_TrimmedCurve(curve, first, last)
    # Curved targets first: OCCT reports a misleading tiny LINE gap for a rational arc.
    for target, name in ((GeomAbs_Circle, "CIRCLE"), (GeomAbs_Ellipse, "ELLIPSE"),
                         (GeomAbs_Line, "LINE")):
        converter = GeomConvert_CurveToAnaCurve(trimmed)
        converter.SetTarget(target)
        try:
            converted = converter.ConvertToAnalytical(
                Precision.PConfusion_s(), trimmed, first, last, first, last)
        except Exception:  # noqa: BLE001
            converted = False
        if converted and converter.Gap() <= Precision.PConfusion_s():
            return name
    return "BSPLINECURVE"


def edge_samples(edge, count=25):
    adaptor = BRepAdaptor_Curve(edge)
    first, last = adaptor.FirstParameter(), adaptor.LastParameter()
    return [adaptor.Value(first + (last - first) * i / (count - 1)) for i in range(count)]


def face_samples(face):
    """9x9 interior UV grid (classifier IN only) plus 13 points per boundary edge."""
    adaptor = BRepAdaptor_Surface(face)
    u0, u1, v0, v1 = BRepTools.UVBounds_s(face)
    result = []
    for i in range(1, 10):
        for j in range(1, 10):
            u, v = u0 + (u1 - u0) * i / 10.0, v0 + (v1 - v0) * j / 10.0
            if BRepClass_FaceClassifier(face, gp_Pnt2d(u, v), 1e-9).State() == TopAbs_IN:
                result.append(adaptor.Value(u, v))
    for edge in _children(face, TopAbs_EDGE, TopoDS.Edge):
        if not BRep_Tool.Degenerated_s(edge):
            result.extend(edge_samples(edge, 13))
    assert result, "oracle face found no support samples"
    return result


def _children(shape, kind, cast):
    found = []
    explorer = TopExp_Explorer(shape, kind)
    while explorer.More():
        child = cast(explorer.Current())
        if not any(old.IsSame(child) for old in found):
            found.append(child)
        explorer.Next()
    return found


def _indices(shape, kind, cast, pool):
    return [next(i for i, item in enumerate(pool) if item.IsSame(child))
            for child in _children(shape, kind, cast)]


def point_shape_distance(value, shape):
    extrema = BRepExtrema_DistShapeShape(
        BRepBuilderAPI_MakeVertex(gp_Pnt(*value)).Vertex(), shape)
    extrema.Perform()
    return extrema.Value() if extrema.IsDone() else math.inf


def part_measure(part, kind):
    props = GProp_GProps()
    if kind == "edge":
        BRepGProp.LinearProperties_s(part, props)
    else:
        BRepGProp.SurfaceProperties_s(part, props, 1e-11)
    return props.Mass()


def independent_part_matches(old, candidate, kind, vector, tolerance):
    """Same family, same length/area within noise, and every sample of each part,
    translated by +vector / -vector, lies within `tolerance` of the other part."""
    old, candidate = ocp(old), ocp(candidate)
    if kind == "face":
        if BRepAdaptor_Surface(old).GetType() != BRepAdaptor_Surface(candidate).GetType():
            return False
        old_samples, candidate_samples = face_samples(old), face_samples(candidate)
    else:
        if curve_family(old) != curve_family(candidate):
            return False
        old_samples, candidate_samples = edge_samples(old), edge_samples(candidate)
    old_mass, new_mass = part_measure(old, kind), part_measure(candidate, kind)
    noise = (8.0 * tolerance if kind == "edge" else
             8.0 * tolerance * max(math.sqrt(abs(old_mass)), tolerance))
    if abs(new_mass - old_mass) > max(2.5e-7 * max(tolerance, abs(old_mass)), noise):
        return False
    inverse = tuple(-value for value in vector)
    for samples, offset, target in ((old_samples, vector, candidate),
                                    (candidate_samples, inverse, old)):
        for sample in samples:
            if point_shape_distance(add((sample.X(), sample.Y(), sample.Z()), offset),
                                    target) > tolerance:
                return False
    return True


def moved_vertex_indices(shape, kind, index):
    faces, edges, vertices = topology(shape)
    if kind == "face":
        return {vertex for edge in _indices(faces[index - 1], TopAbs_EDGE, TopoDS.Edge, edges)
                for vertex in _indices(edges[edge], TopAbs_VERTEX, TopoDS.Vertex, vertices)}
    if kind == "edge":
        return set(_indices(edges[index - 1], TopAbs_VERTEX, TopoDS.Vertex, vertices))
    return {index - 1}


def independent_translated_matches(before, after, kind, index, vector, tolerance=None):
    """1-based indices of `after` parts matching the selected `before` part moved by
    `vector`. Callers whose source carries looser stored tolerances (rebuilt fillets)
    pass their own bound; the default is the tight ULP bound."""
    old_faces, old_edges, old_vertices = topology(before)
    new_faces, new_edges, new_vertices = topology(after)
    tolerance = independent_tolerance(before) if tolerance is None else tolerance
    if kind == "vertex":
        target = add(point(old_vertices[index - 1]), vector)
        return [i for i, vertex in enumerate(new_vertices, 1)
                if distance(point(vertex), target) <= tolerance]
    old, candidates = ((old_faces[index - 1], new_faces) if kind == "face" else
                       (old_edges[index - 1], new_edges))
    return [i for i, candidate in enumerate(candidates, 1)
            if independent_part_matches(old, candidate, kind, vector, tolerance)]


def strict_vertex_containment(before, after, kind, index, vector):
    """Old vertices map one-to-one onto new ones: moved ones translated, others fixed."""
    old_vertices, new_vertices = topology(before)[2], topology(after)[2]
    if len(old_vertices) != len(new_vertices):
        return False
    moved = moved_vertex_indices(before, kind, index)
    tolerance = independent_tolerance(before)
    unused = set(range(len(new_vertices)))
    for old_index, vertex in enumerate(old_vertices):
        expected = add(point(vertex), vector) if old_index in moved else point(vertex)
        matches = [new_index for new_index in unused
                   if distance(expected, point(new_vertices[new_index])) <= tolerance]
        if len(matches) != 1:
            return False
        unused.remove(matches[0])
    return not unused


def unchanged_faces_preserved(before, after, kind, index):
    """Every face touching no moved vertex has exactly one identical face in `after`.

    Tolerance floor is OCCT's 1e-7 confusion or the stored tolerance, matching the
    build tolerance an unchanged face is copied under."""
    faces, edges, vertices = topology(before)
    moved = moved_vertex_indices(before, kind, index)
    changed_edges = {e for e, edge in enumerate(edges) if moved.intersection(
        _indices(edge, TopAbs_VERTEX, TopoDS.Vertex, vertices))}
    tolerance = max(independent_tolerance(before), stored_tolerance(before),
                    Precision.Confusion_s())
    candidates = topology(after)[0]
    for face in faces:
        if changed_edges.intersection(_indices(face, TopAbs_EDGE, TopoDS.Edge, edges)):
            continue
        if sum(independent_part_matches(face, candidate, "face", (0.0, 0.0, 0.0), tolerance)
               for candidate in candidates) != 1:
            return False
    return True


def exact_face_subset(shape):
    """Only PLANE/CYLINDER/SPHERE/BSPLINE faces, BSplines at most degree 8."""
    if not set(ob.face_types(shape)) <= {"PLANE", "CYLINDER", "SPHERE", "BSPLINE"}:
        return False
    for face in topology(shape)[0]:
        adaptor = BRepAdaptor_Surface(face)
        if adaptor.GetType() == GeomAbs_BSplineSurface:
            surface = adaptor.BSpline()
            if surface.UDegree() > 8 or surface.VDegree() > 8:
                return False
    return True


def verdicts(before, after, kind, index, vector):
    """Each named acceptance condition for one local move."""
    return {
        "airtight": ob.is_airtight(after),
        "topology": topology_counts(after) == topology_counts(before),
        "selected": len(independent_translated_matches(
            before, after, kind, index, vector)) == 1,
        "containment": strict_vertex_containment(before, after, kind, index, vector),
        "unchanged": unchanged_faces_preserved(before, after, kind, index),
        "face_subset": exact_face_subset(after),
        "positive_volume": ob.volume(after) > 0.0,
        "self_intersection": BRepAlgoAPI_Check(ocp(after)).IsValid(),
    }


def validate_result(before, after, kind, index, vector):
    """True only when every verdict holds; prints the verdicts otherwise."""
    result = verdicts(before, after, kind, index, vector)
    if not all(result.values()):
        print(f"    oracle detail {kind}{index} {vector}: {result}")
    return all(result.values())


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


def parent_shape(scale=1.0, transform=None):
    """`parent_recipe` built with Python/OCP primitives, independent of native replay."""
    shape = ob.from_recipe({"kind": "box", "dx": 20.0 * scale, "dy": 10.0 * scale, "dz": 33.8393 * scale})
    shape = ob.bevel_edges(ob.bevel_edges(shape, scale, [4]), scale, [13])
    return shape if transform is None else ob.transform(shape, transform)


def move_recipe(parent, shape, kind, index, vector, index_hint=None):
    """A ``local_move`` recipe; the target signature is persisted recipe data only."""
    return {"kind": "local_move", "a": parent, "component": kind,
            "index": index if index_hint is None else index_hint,
            "vector": list(vector),
            "target": ob.local_subobject_signature(shape, kind, index)}


def translated_sphere(center, radius):
    """A downstream-boolean cutter: a sphere primitive moved to `center`."""
    return ob.transform(ob.from_recipe({"kind": "sphere", "radius": radius}), [1.0, 0.0, 0.0, center[0],
                                                 0.0, 1.0, 0.0, center[1],
                                                 0.0, 0.0, 1.0, center[2],
                                                 0.0, 0.0, 0.0, 1.0])
