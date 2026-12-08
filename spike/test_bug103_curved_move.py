"""Bug #103: exact local movement after nested box edits and an analytic fillet."""
import importlib.util
import os
import sys
import types

import rhino3dm as r3

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
if not os.environ.get("NARWHAL_GEOMETRY_CORE"):
    candidate = os.path.join(
        ROOT, "native", "geometry_core", "target", "release",
        "libnarwhal_geometry_core.so")
    if os.path.isfile(candidate):
        os.environ["NARWHAL_GEOMETRY_CORE"] = candidate
pkg = types.ModuleType("narwhal3d")
pkg.__path__ = [os.path.join(ROOT, "narwhal3d")]
sys.modules["narwhal3d"] = pkg


def load(name, relative):
    spec = importlib.util.spec_from_file_location(name, os.path.join(ROOT, relative))
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


load("narwhal3d.cplane", "narwhal3d/cplane.py")
bridge = load("narwhal3d.bridge", "narwhal3d/bridge.py")
from narwhal3d import kernel  # noqa: E402
from narwhal3d.kernel import occt_backend as occt, onbrep  # noqa: E402

if not occt.available():
    print(f"SKIP: bug #103 needs OCCT ({occt.unavailable_reason()})")
    raise SystemExit(0)


def shape_of(geom):
    return kernel.master_of(geom) or bridge._occt_operand(geom)


def translated_matches(before, after, kind, index, vector):
    tables = {"face": occt.unique_faces, "edge": occt._unique_edges,
              "vertex": occt._unique_vertices}
    old_part = tables[kind](shape_of(before))[index - 1]
    candidates = tables[kind](shape_of(after))
    if kind == "vertex":
        target = occt._local_add(occt._local_point(old_part), vector)
        return [position for position, candidate in enumerate(candidates, 1)
                if occt._local_distance(target, occt._local_point(candidate)) <= 1e-8]
    return [position for position, candidate in enumerate(candidates, 1)
            if occt._local_translated_match(old_part, candidate, kind, vector, 1e-8)]


# Public-safe deterministic reconstruction of private report file 0103.3dm.
x0, y0 = -6.477947513076515, -33.190338963562695
dx, dy, dz = 34.1133890286797, 36.843464326216235, 37.15776896423896
box = bridge.make_box((x0, y0, 0.0), (x0 + dx, y0 + dy, 0.0), dz)
edge_moved = bridge.move_subobject(
    box, "edge", 6, (25.787460065679063, 0.0, 14.664984059400204))
vertex_moved = bridge.move_subobject(
    edge_moved, "vertex", 6, (-11.01420535459281, -35.323344422237696, 0.0))
filleted = bridge.bevel_edges_occt(vertex_moved, 5.0, edge_indices=[8])
source_shape = shape_of(filleted)
source_recipe = kernel.recipe_of(filleted)
assert source_shape is not None and source_recipe["kind"] == "fillet"
assert occt.face_types(source_shape) == {"BSPLINE": 4, "PLANE": 3}
assert occt.is_airtight(source_shape) and occt.is_valid(source_shape)
assert bridge._modifier_base(source_recipe)["kind"] == "box"
writer_available = onbrep.available()
if writer_available:
    assert onbrep.exact_brep(source_shape, occt) is not None, onbrep.last_error()
assert len(source_recipe.get("edge_targets", ())) == 1



def fallback_replay(recipe):
    """The parent as the Python fallback move builds it (no native geometry). Production
    recipe replay is native, so the fallback's construction is made from the same kernel
    calls the retired Python replay used (as in spike/test_local_brep_move.py)."""
    kind = recipe["kind"]
    if kind == "box":
        shape = occt.make_box(recipe["dx"], recipe["dy"], recipe["dz"])
    elif kind == "local_move":
        base = fallback_replay(recipe["a"])
        resolved = occt._local_resolve_target(
            base, recipe["component"], recipe["index"], recipe["target"],
            occt._local_tolerances(base)) + 1
        shape = occt.move_subobject_local(base, recipe["component"], resolved,
                                          recipe["vector"], target_signature=None)
    else:
        raise AssertionError(f"fixture kind {kind!r} is not part of this suite")
    if recipe.get("xform"):
        shape = occt.transform(shape, recipe["xform"])
    return shape


# The fallback numbers the parent's edges differently, so a fillet recorded there carries
# a different edge hint. Without this the edge_targets checks below could not fail.
compatibility_parent = fallback_replay(source_recipe["a"])
compatibility_index = occt._local_resolve_target(
    compatibility_parent, "edge", source_recipe["edges"][0],
    source_recipe["edge_targets"][0], occt._local_tolerances(compatibility_parent)) + 1
assert compatibility_index != source_recipe["edges"][0]
compatibility_fillet = occt.bevel_edges(
    compatibility_parent, source_recipe["size"], [compatibility_index])
assert occt.is_valid(compatibility_fillet) and occt.is_airtight(compatibility_fillet)
assert occt.face_types(compatibility_fillet) == occt.face_types(source_shape)

# Native replay of that fallback-recorded recipe must re-resolve the edge from its target
# and rebuild the same solid; the stale hint alone fillets a different edge.
source_volume = occt.volume(source_shape)
stale_recipe = dict(source_recipe, edges=[compatibility_index])
replayed = occt.from_recipe(stale_recipe)
assert occt.is_valid(replayed) and occt.is_airtight(replayed)
assert occt.face_types(replayed) == occt.face_types(source_shape)
assert abs(occt.volume(replayed) - source_volume) <= 1e-9 * source_volume, occt.volume(replayed)
hint_only = {k: v for k, v in stale_recipe.items() if k != "edge_targets"}
assert abs(occt.volume(occt.from_recipe(hint_only)) - source_volume) > 1e-6 * source_volume

cases = (
    ("vertex", 3, {"BSPLINE": 4, "PLANE": 3}),
    ("face", 5, {"BSPLINE": 4, "PLANE": 3}),
    ("vertex", 10, {"BSPLINE": 5, "PLANE": 2}),
    ("face", 7, {"BSPLINE": 4, "PLANE": 3}),
)
vector = (0.25, 0.0, 0.0)
for kind, index, expected_types in cases:
    moved = bridge.move_subobject(filleted, kind, index, vector)
    moved_shape = kernel.master_of(moved)
    recipe = kernel.recipe_of(moved)
    assert moved_shape is not None and recipe["kind"] == "local_move"
    assert recipe["a"] == source_recipe
    assert occt.face_types(moved_shape) == expected_types
    assert occt.is_airtight(moved_shape) and occt.is_valid(moved_shape)
    assert kernel.honesty_problem(moved) is None
    if writer_available:
        assert onbrep.exact_brep(moved_shape, occt) is not None, onbrep.last_error()
    assert len(translated_matches(filleted, moved, kind, index, vector)) == 1
    rebuilt = occt.from_recipe(recipe)
    assert occt.is_airtight(rebuilt) and occt.is_valid(rebuilt)
    assert occt.face_types(rebuilt) == expected_types
    assert abs(occt.volume(rebuilt) - occt.volume(moved_shape)) <= 1e-8

print("BUG 103 CURVED MOVE PASSED")
