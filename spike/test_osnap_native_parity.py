"""Object snaps through selection_core: the same snap as the retired scalar pipeline.

Run under Blender (the scalar reference projects with Blender's own
`location_3d_to_region_2d`):
  NARWHAL_SELECTION_CORE=$PWD/native/selection_core/target/release/libnarwhal_selection_core.so \
      tools/blender-patched/blender -b --factory-startup --python-exit-code 1 \
      --python spike/test_osnap_native_parity.py

The selection core is REQUIRED: there is no Python snap candidate pipeline.
Perp/Tan/Int candidates must equal the retired Python pipeline's, frozen before
deletion (native/selection_core/tests/data/osnap_python_capture.json). The
static candidates and the scalar projected-pixel scoring were retired at gate 32
(ledger: osnap-screen-static-scoring-fallback); their `best_on_screen` answers for
END, MID, CEN, QUAD, KNOT, POINT, INT, PERP and TAN, alone and together, in four
views and at thousands of cursor positions (with exact ties inside one mode), and
for Near as a fallback to END, INT and PERP, were frozen as SHA-256 digests in
native/selection_core/tests/data/osnap_screen_capture.json. The native route must
reproduce every (mode, point, target, distance) bit for bit, and every missing or
failing hook is refused by name.
"""
import hashlib
import json
import math
import os
from pathlib import Path
import random
import sys
import types

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
os.environ.setdefault("NARWHAL_SELECTION_CORE", os.path.join(
    ROOT, "artifacts", "selection-core", "linux-x86_64", "libnarwhal_selection_core.so"))
LIBRARY = os.environ["NARWHAL_SELECTION_CORE"]
sys.path.insert(0, ROOT)

import bpy_extras.view3d_utils as v3u  # noqa: E402
from mathutils import Matrix, Vector  # noqa: E402
import numpy as np  # noqa: E402

from narwhal3d import cplane, native_selection, osnap  # noqa: E402

checks = []


def check(ok, label):
    checks.append((bool(ok), label))
    print(f"  {'ok  ' if ok else 'FAIL'} {label}")


def perspective(eye, width=1200, height=800, fov_deg=50.0, target=(4.0, 1.0, 0.0)):
    eye, target = Vector(eye), Vector(target)
    forward = (target - eye).normalized()
    right = forward.cross(Vector((0, 0, 1)))
    right = right.normalized() if right.length > 1e-9 else Vector((1, 0, 0))
    up = right.cross(forward)
    view = Matrix(((*right, -right.dot(eye)), (*up, -up.dot(eye)),
                   (*(-forward), forward.dot(eye)), (0, 0, 0, 1)))
    f = 1.0 / math.tan(math.radians(fov_deg / 2))
    near, far = 0.5, 5000.0
    proj = Matrix(((f * height / width, 0, 0, 0), (0, f, 0, 0),
                   (0, 0, (far + near) / (near - far), 2 * far * near / (near - far)),
                   (0, 0, -1, 0)))
    return (types.SimpleNamespace(perspective_matrix=proj @ view),
            types.SimpleNamespace(width=width, height=height, x=0, y=0))


def top_ortho(width=1000, height=700, scale=0.09):
    """An orthographic Top view centred near (4, 1)."""
    aspect = height / width
    matrix = Matrix(((scale * aspect, 0, 0, -4.0 * scale * aspect),
                     (0, scale, 0, -1.0 * scale), (0, 0, -0.001, 0), (0, 0, 0, 1)))
    return (types.SimpleNamespace(perspective_matrix=matrix),
            types.SimpleNamespace(width=width, height=height, x=0, y=0))


def exact_top(size=512):
    """An orthographic Top view in which every fixture coordinate projects to an
    exact pixel (power-of-two scale), so equal distances are exactly equal and
    only the candidate order decides between them."""
    matrix = Matrix(((1 / 16, 0, 0, 0), (0, 1 / 16, 0, 0), (0, 0, -1 / 1024, 0), (0, 0, 0, 1)))
    return (types.SimpleNamespace(perspective_matrix=matrix),
            types.SimpleNamespace(width=size, height=size, x=0, y=0))


def line(a, b, n=24, **kwargs):
    points = [tuple(a[i] + (b[i] - a[i]) * k / n for i in range(3)) for k in range(n + 1)]
    return osnap.SnapTarget(points=points, vertices=(a, b), **kwargs)


def circle(center, radius, n=72, z=0.0, **kwargs):
    points = [(center[0] + radius * math.cos(2 * math.pi * k / n),
               center[1] + radius * math.sin(2 * math.pi * k / n), z) for k in range(n)]
    points.append(points[0])
    return osnap.SnapTarget(points=points, vertices=(points[0],),
                            knots=tuple(points[k * n // 4] for k in (1, 2, 3)),
                            center=(center[0], center[1], z), closed=True, **kwargs)


def fixtures():
    square = ((-4.0, -3.0, 0.0), (-1.0, -3.0, 0.0), (-1.0, 0.0, 0.0), (-4.0, 0.0, 0.0))
    wave = [(6.0 + 0.25 * k, 3.0 + math.sin(0.5 * k), 2.0) for k in range(25)]
    return (
        line((0.0, 0.0, 0.0), (10.0, 0.0, 0.0), name="A"),
        line((10.0, 0.0, 0.0), (10.0, 8.0, 0.0), name="B"),        # END tie with A
        line((2.0, 0.0, 0.0), (8.0, 0.0, 0.0), name="C"),          # on A: MID/Perp/Int ties
        line((5.0, -3.0, 0.0), (5.0, 3.0, 0.0), name="D"),         # crosses A and C
        line((0.0, 4.0, 0.0), (10.0, -1.0, 0.0), name="E"),        # crosses A, B, D
        osnap.SnapTarget(points=square + square[:1], vertices=square + square[:1],
                         center=(-2.5, -1.5, 0.0), closed=True, name="Square"),
        circle((3.0, 4.0), 2.0, name="Circle"),
        circle((3.0, 4.0), 2.0, name="Circle2"),                   # coincident circle
        osnap.SnapTarget(points=wave, vertices=(wave[0], wave[-1]),
                         knots=tuple(wave[k] for k in (6, 12, 18)), name="Wave"),
        osnap.SnapTarget.point((0.0, 0.0, 0.0), name="P0"),
        osnap.SnapTarget.point((7.0, 6.0, 1.0), name="P1"),
        osnap.SnapTarget.point((7.0, 6.0, 1.0), name="P2"),        # POINT tie
        # Two Int points 4 px apart in the exact view, binary-exact throughout.
        line((0.0, -6.0, 0.0), (4.0, -6.0, 0.0), n=8, name="H"),
        line((1.0, -7.0, 0.0), (1.0, -5.0, 0.0), n=4, name="F"),
        line((1.5, -7.0, 0.0), (1.5, -5.0, 0.0), n=4, name="G"),
    )


def hooks(region, rv3d):
    """`ui.snap_at`'s closures, on a fake region."""
    matrix = np.asarray(rv3d.perspective_matrix, dtype=np.float64)

    def project(point):
        q = v3u.location_3d_to_region_2d(region, rv3d, Vector(point))
        return None if q is None else (q.x, q.y)

    def project_distance_batch(points, mouse, radius):
        return native_selection.projected_snap_distances(
            points, matrix, region.width, region.height, mouse, radius)

    def project_near_batch(polylines, mouse):
        return native_selection.nearest_projected_polylines(
            polylines, matrix, region.width, region.height, mouse)

    def discrete_batch(targets, modes, plane, mouse, radius):
        return native_selection.discrete_snap_survivors(
            targets, modes, plane, matrix, region.width, region.height, mouse, radius)

    return project, dict(project_near_batch=project_near_batch,
                         project_distance_batch=project_distance_batch,
                         discrete_batch=discrete_batch)


def unproject(region, rv3d, pixel, depth_point):
    """The world point at `pixel`, at `depth_point`'s depth: a cursor that
    projects onto `pixel`, as the snap engine only measures its projection."""
    matrix = rv3d.perspective_matrix
    clip = matrix @ Vector((*depth_point, 1.0))
    ndc = Vector((2.0 * pixel[0] / region.width - 1.0,
                  2.0 * pixel[1] / region.height - 1.0, clip.z / clip.w, 1.0))
    world = matrix.inverted() @ ndc
    return tuple(world.xyz / world.w)


def key(snap):
    if snap is None:
        return None
    return (snap.mode, snap.point, snap.target.name, snap.distance)


def use_library(on):
    os.environ["NARWHAL_SELECTION_CORE"] = LIBRARY if on else LIBRARY + ".absent"



def digest_key(snap):
    if snap is None:
        return "None"
    return "|".join((snap.mode, ",".join(float(v).hex() for v in snap.point),
                     snap.target.name, float(snap.distance).hex()))


def digest(rows):
    return hashlib.sha256("\n".join(rows).encode()).hexdigest()


S = osnap
STATIC = (S.END, S.MID, S.CEN, S.QUAD, S.KNOT, S.POINT)
MODE_SETS = ([(mode,) for mode in STATIC + (S.INT, S.PERP, S.TAN)]
             + [STATIC + (S.INT, S.PERP, S.TAN), (S.END, S.INT), (S.MID, S.PERP, S.TAN),
                (S.INT, S.PERP), (S.CEN, S.QUAD, S.TAN), (S.PERP, S.TAN)])
RADIUS = 10.0
DATA = Path(ROOT) / "native/selection_core/tests/data"

targets = fixtures()
plane = cplane.WORLD_TOP
views = [("exact", *exact_top()), ("top", *top_ortho()), ("persp", *perspective((14.0, -16.0, 11.0))),
         ("low", *perspective((-9.0, 12.0, 3.0)))]
bases = (None, (3.0, 5.0, 0.0), (6.0, -2.0, 0.0), (1.0, 1.0, 0.0))

use_library(True)
check(native_selection.available(), f"selection_core loads from {LIBRARY}")

CAPTURE = json.loads((DATA / "osnap_python_capture.json").read_text())
SCREEN = json.loads((DATA / "osnap_screen_capture.json").read_text())

check(not any(hasattr(osnap, name) for name in (
          "candidates", "best", "intersection_targets", "quadrant_points",
          "segment_midpoints", "arc_length_midpoint", "_target_mids", "_target_quads",
          "perpendicular_points", "tangent_points", "_segments_cross", "_bbox_overlap",
          "_seg_bbox", "segments_screen_distance")),
      "the retired Python snap candidate, Perp/Tan/Int and segment-distance code is absent")
check("project_batch" not in osnap.best_on_screen.__code__.co_varnames,
      "best_on_screen has no packed or scalar projected-pixel scoring hook")


def dynamic_rows(scene, base):
    """Perp/Tan by target (Perp first), then Int: the retired pipeline's order."""
    wanted = {S.PERP, S.TAN, S.INT}
    rows = []
    if base is not None:
        by_target = osnap._native_perp_tan(scene, wanted, base)
        for target, points in zip(scene, by_target):
            for mode in (S.PERP, S.TAN):
                rows.extend([mode, target.name, [float(v) for v in p]] for p in points[mode])
    curve_targets = osnap._int_targets(scene)
    if len(curve_targets) >= 2:
        rows.extend([S.INT, target.name, [float(v) for v in p]]
                    for p, target in osnap._native_intersections(curve_targets))
    return rows


many_scene = []
for k in range(400):
    x, y = (k % 20) * 1.3, (k // 20) * 1.1
    many_scene.append(line((x, y, 0.0), (x + 1.7, y + 0.9, 0.0), n=16, name=f"L{k}"))
    if k % 4 == 0:
        many_scene.append(circle((x + 0.5, y + 0.5), 0.4, n=48, name=f"C{k}"))
golden_ok = (all(dynamic_rows(targets, eval(base)) == rows  # noqa: S307 -- repr of a tuple
                 for base, rows in CAPTURE["fixtures"].items())
             and dynamic_rows(targets, None) == CAPTURE["fixtures_int_only"]
             and dynamic_rows(tuple(many_scene), (1.0, 1.0, 0.0)) == CAPTURE["many_scene"])
check(golden_ok and len(CAPTURE["fixtures"]) == 3 and len(CAPTURE["many_scene"]) > 300,
      "native Perp/Tan/Int candidates equal the retired Python pipeline's frozen rows "
      "(points bit-exact, target order kept)")
use_library(False)
native_selection._reset_for_tests()
try:
    osnap._native_perp_tan(targets, {S.PERP}, (3.0, 5.0, 0.0))
except native_selection.SelectionCoreUnavailable as exc:
    absent_refusal = str(exc)
else:
    absent_refusal = ""
use_library(True)
check(absent_refusal.startswith(
          "required native selection core libnarwhal_selection_core is unavailable")
      and LIBRARY + ".absent" in absent_refusal,
      "without the selection core Perp refuses by name instead of running Python")

# Every candidate, natively: with a matrix that projects every point onto the mouse,
# the static survivors are all static candidates, and the dynamic rows all of Perp,
# Tan and Int. The capture's cursors were built from these points.
ON_MOUSE = np.zeros((4, 4))
ON_MOUSE[3, 3] = 1.0
all_modes = STATIC + (S.INT, S.PERP, S.TAN)
offered = {}
static_rows = native_selection.discrete_snap_survivors(
    targets, STATIC, plane, ON_MOUSE, 100, 100, (50.0, 50.0), 1.0)
for base in bases:
    for point, target_index, mode, _distance in static_rows:
        offered.setdefault((base, mode, tuple(float(v) for v in point)), set()).add(
            targets[int(target_index)].name)
    for point, mode, target in osnap._native_dynamic_world(targets, set(all_modes), base):
        offered.setdefault((base, mode, tuple(float(v) for v in point)), set()).add(target.name)
check(len(offered) == 700, f"the fixtures offer the captured 700 candidates ({len(offered)})")

rng = random.Random(73)
compared = hits = tie_hits = equidistant = 0
matrix_ok = {}
for view_name, rv3d, region in views:
    project, batch = hooks(region, rv3d)
    # Cursor positions: on a sample of the candidates (exactly and jittered within
    # the radius), plus random ones across the region.
    spots = {}
    for (base, mode, point) in offered:
        pixel = project(point)
        if pixel is not None:
            spots.setdefault((round(pixel[0], 3), round(pixel[1], 3)), (pixel, point))
    spots = sorted(spots.values())
    rng.shuffle(spots)
    cursors = []
    for pixel, depth in spots[:80]:
        cursors.append(unproject(region, rv3d, pixel, depth))
        jitter = (pixel[0] + rng.uniform(-12, 12), pixel[1] + rng.uniform(-12, 12))
        cursors.append(unproject(region, rv3d, jitter, depth))
    for _ in range(60):
        pixel = (rng.uniform(0, region.width), rng.uniform(0, region.height))
        cursors.append(unproject(region, rv3d, pixel, (4.0, 1.0, 0.0)))
    # In the exact view, halfway between two different points one mode offers:
    # both are exactly as far, so only the order breaks the tie.
    halfway = set()
    if view_name == "exact":
        by_mode = {}
        for (base, mode, point) in offered:
            by_mode.setdefault(mode, set()).add(project(point))
        for pixels in by_mode.values():
            pixels = sorted(pixels)
            for i, a in enumerate(pixels):
                for b in pixels[i + 1:]:
                    if math.dist(a, b) < 2 * RADIUS:
                        halfway.add(((a[0] + b[0]) / 2, (a[1] + b[1]) / 2))
        halfway = sorted(halfway)
        rng.shuffle(halfway)
        halfway = halfway[:150]
        for pixel in halfway:
            cursors.append(unproject(region, rv3d, pixel, (0.0, 0.0, 0.0)))
        halfway = set(cursors[-len(halfway):]) if halfway else set()
    rows = []
    for modes in MODE_SETS:
        for base in (bases if set(modes) & {S.PERP, S.TAN} else (None,)):
            for cursor in cursors:
                actual = osnap.best_on_screen(targets, cursor, modes, project, RADIUS,
                                              plane, base=base, **batch)
                rows.append(digest_key(actual))
                compared += 1
                if actual is not None:
                    hits += 1
                    tie_hits += len(offered.get(
                        (base, actual.mode, tuple(float(v) for v in actual.point)), ())) > 1
                    equidistant += cursor in halfway
    frozen = SCREEN["matrix"][view_name]
    matrix_ok[view_name] = len(rows) == frozen["rows"] and digest(rows) == frozen["sha256"]

print(f"  {compared} snaps compared ({hits} hits, {tie_hits} on a tied point, "
      f"{equidistant} halfway between two)")
check(compared > 5000 and hits > compared // 5,
      "the matrix covers every mode and view with many hits")
check(tie_hits > 100, "the fixtures produce exact ties between targets in one mode")
check(equidistant > 50, "the exact view produces exact ties between points in one mode")
check(all(matrix_ok.values()) and len(matrix_ok) == 4,
      f"the native route chooses the retired scalar pipeline's snap, bit for bit ({matrix_ok})")

# Mid's points equal the retired `_target_mids`' (with `arc_length_midpoint`), bit for
# bit, on uneven polylines.
arc_rng = random.Random(7300)
mids = []
for _ in range(400):
    count = arc_rng.randint(2, 40)
    scale = 10.0 ** arc_rng.uniform(-3, 4)
    points = [tuple(arc_rng.uniform(-scale, scale) for _ in range(3)) for _ in range(count)]
    target = osnap.SnapTarget(points=points, vertices=points, closed=arc_rng.random() < 0.3)
    rows = native_selection.discrete_snap_survivors(
        (target,), (S.MID,), plane, ON_MOUSE, 100, 100, (50.0, 50.0), 1.0)
    mids.append(";".join(",".join(float(v).hex() for v in row[0]) for row in rows or ()))
check(len(mids) == SCREEN["mid"]["rows"] and digest(mids) == SCREEN["mid"]["sha256"],
      "native Mid points are bit-identical to the retired Python Mid points")

# Every mode reaches the snap in at least one view.
seen = set()
for view_name, rv3d, region in views:
    project, batch = hooks(region, rv3d)
    for (base, mode, point) in offered:
        if base != (3.0, 5.0, 0.0):
            continue
        pixel = project(point)
        if pixel is None:
            continue
        cursor = unproject(region, rv3d, pixel, point)
        got = osnap.best_on_screen(targets, cursor, (mode,), project, RADIUS,
                                   plane, base=base, **batch)
        if got is not None:
            seen.add(got.mode)
check(set(all_modes) <= seen, f"each mode is chosen through the native route ({sorted(seen)})")

# A declined native Int offers no Int (there is no Python Int to fall back to), and a
# malformed native Perp row is a named fault.
project, batch = hooks(views[0][2], views[0][1])
cursor = unproject(views[0][2], views[0][1], project((5.0, 0.0, 0.0)), (5.0, 0.0, 0.0))
reference = osnap.best_on_screen(targets, cursor, all_modes, project, RADIUS, plane,
                                 base=(3.0, 5.0, 0.0), **batch)
real_int = native_selection.intersection_points
without_int = osnap.best_on_screen(targets, cursor, tuple(m for m in all_modes if m != S.INT),
                                   project, RADIUS, plane, base=(3.0, 5.0, 0.0), **batch)
native_selection.intersection_points = lambda *_a, **_k: None
declined = osnap.best_on_screen(targets, cursor, all_modes, project, RADIUS, plane,
                                base=(3.0, 5.0, 0.0), **batch)
native_selection.intersection_points = real_int
check(key(declined) == key(without_int) and key(reference) != key(without_int),
      "a declined native Int offers no Int snap")


def refusal(call):
    try:
        call()
    except native_selection.SelectionCoreUnavailable:
        return "unavailable"
    except native_selection.SelectionCoreFault:
        return "fault"
    return None


use_library(False)
check(refusal(lambda: osnap.best_on_screen(targets, cursor, (S.END,), project, RADIUS,
                                           plane, **batch)) == "unavailable",
      "without the selection core the screen snap refuses by name")
use_library(True)
real_pt = native_selection.perpendicular_tangent_points
native_selection.perpendicular_tangent_points = (
    lambda *_a, **_k: (((0.0, 0.0, 0.0), 99, "Perp"),))
malformed_perp = refusal(lambda: osnap.best_on_screen(
    targets, cursor, all_modes, project, RADIUS, plane, base=(3.0, 5.0, 0.0), **batch))
native_selection.perpendicular_tangent_points = real_pt
check(malformed_perp == "fault", "a malformed native Perp row is a named fault")

# The retired fallbacks: a missing hook or one answering None is refused by name,
# a malformed answer is a named fault. Nothing reruns a Python pipeline.
refusal_cases = (
    ("no discrete batch", (S.END,), dict(batch, discrete_batch=None), "unavailable"),
    ("discrete batch answers None", (S.END,),
     dict(batch, discrete_batch=lambda *_a: None), "unavailable"),
    ("discrete row out of range", (S.END,),
     dict(batch, discrete_batch=lambda *_a: (((0.0, 0.0, 0.0), 999, S.END, 0.0),)), "fault"),
    ("discrete row of an unwanted mode", (S.END,),
     dict(batch, discrete_batch=lambda *_a: (((0.0, 0.0, 0.0), 0, S.MID, 0.0),)), "fault"),
    ("discrete row beyond the radius", (S.END,),
     dict(batch, discrete_batch=lambda *_a: (((0.0, 0.0, 0.0), 0, S.END, RADIUS * 2),)),
     "fault"),
    ("discrete row not a 4-tuple", (S.END,),
     dict(batch, discrete_batch=lambda *_a: ((0.0, 0.0),)), "fault"),
    ("no distance batch for Int", (S.INT,), dict(batch, project_distance_batch=None),
     "unavailable"),
    ("distance batch answers None", (S.INT,),
     dict(batch, project_distance_batch=lambda *_a: None), "unavailable"),
    ("distance survivor out of range", (S.INT,),
     dict(batch, project_distance_batch=lambda *_a: ((10 ** 6,), (0.0,))), "fault"),
    ("distance survivors unordered", (S.INT,),
     dict(batch, project_distance_batch=lambda *_a: ((1, 0), (0.0, 0.0))), "fault"),
    ("distance beyond the radius", (S.INT,),
     dict(batch, project_distance_batch=lambda *_a: ((0,), (RADIUS * 2,))), "fault"),
    ("distance answer not a pair", (S.INT,),
     dict(batch, project_distance_batch=lambda *_a: (0,)), "fault"),
)
for label, modes, hook, expected in refusal_cases:
    got = refusal(lambda modes=modes, hook=hook: osnap.best_on_screen(
        targets, cursor, modes, project, RADIUS, plane, **hook))
    check(got == expected, f"{label}: {expected} by name ({got})")
check(refusal(lambda: osnap.best_on_screen(
          targets, cursor, (S.NEAR,), project, RADIUS, plane,
          **dict(batch, project_distance_batch=None))) == "unavailable",
      "Near without the distance batch is refused by name, not scored in Python")
try:
    osnap.best_on_screen(targets, cursor, (S.END,), project, None, plane, **batch)
except ValueError:
    no_radius = True
else:
    no_radius = False
check(no_radius, "screen Osnap without a pixel radius is refused, never unlimited")

# Near is a FALLBACK to the discrete snaps. A discrete snap in reach is the answer,
# even where Near is closer. With none in reach, Near answers. END, INT and PERP each
# with NEAR, per view and cursor, against the retired pipeline's frozen answers.
NEAR_SETS = ((S.END, S.NEAR), (S.INT, S.NEAR), (S.PERP, S.NEAR))
NEAR_BASES = (bases[1], bases[2])


def near_jitter(pixel, rng_local):
    return (pixel[0] + rng_local.uniform(-1.5 * RADIUS, 1.5 * RADIUS),
            pixel[1] + rng_local.uniform(-1.5 * RADIUS, 1.5 * RADIUS))


def near_cursors(view_index, rv3d, region):
    """Cursors with a discrete snap in reach (on one, exact and jittered) and cursors
    on the curves, where none may be in reach. Deterministic per view."""
    rng_local = random.Random(9100 + view_index)
    project, _batch = hooks(region, rv3d)
    spots = {}
    for (_base, _mode, point) in offered:
        pixel = project(point)
        if pixel is not None:
            spots.setdefault((round(pixel[0], 3), round(pixel[1], 3)), (pixel, point))
    spots = sorted(spots.values())
    rng_local.shuffle(spots)
    cursors = []
    for pixel, depth in spots[:40]:
        cursors.append(unproject(region, rv3d, pixel, depth))
        cursors.append(unproject(region, rv3d, near_jitter(pixel, rng_local), depth))
    curve = [point for target in targets if not target.is_point for point in target.points[::12]]
    rng_local.shuffle(curve)
    for point in curve[:80]:
        pixel = project(point)
        if pixel is not None:
            cursors.append(unproject(region, rv3d, pixel, point))
            cursors.append(unproject(region, rv3d, near_jitter(pixel, rng_local), point))
    return cursors


def near_differential():
    """Native `best_on_screen` for every NEAR set, against the frozen digests.
    Returns the counts and the views that differ."""
    counts = {"cursors": 0, "discrete_in_reach": 0, "near_wins": 0,
              "near_beats_discrete": 0, "non_near_without_discrete": 0}
    differ = []
    for index, (view_name, rv3d, region) in enumerate(views):
        project, batch = hooks(region, rv3d)
        rows = []
        for cursor in near_cursors(index, rv3d, region):
            for modes in NEAR_SETS:
                discrete_modes = tuple(m for m in modes if m != S.NEAR)
                for base in (NEAR_BASES if S.PERP in modes else (None,)):
                    discrete = osnap.best_on_screen(targets, cursor, discrete_modes, project,
                                                    RADIUS, plane, base=base, **batch)
                    actual = osnap.best_on_screen(targets, cursor, modes, project,
                                                  RADIUS, plane, base=base, **batch)
                    rows.append(digest_key(actual))
                    counts["cursors"] += 1
                    if discrete is not None:
                        counts["discrete_in_reach"] += 1
                        if actual is None or actual.mode == S.NEAR:
                            counts["near_beats_discrete"] += 1
                    elif actual is not None:
                        if actual.mode == S.NEAR:
                            counts["near_wins"] += 1
                        else:
                            counts["non_near_without_discrete"] += 1
        frozen = SCREEN["near"][view_name]
        if len(rows) != frozen["rows"] or digest(rows) != frozen["sha256"]:
            differ.append(view_name)
    return counts, differ


near_counts, near_differ = near_differential()
print(f"  Near with discrete: {near_counts}")
check(not near_differ,
      f"Near with a discrete mode: the native route equals the frozen answers (differ: {near_differ})")
check(near_counts["near_beats_discrete"] == 0 and near_counts["non_near_without_discrete"] == 0,
      "Near is a fallback: a discrete snap in reach always wins, and Near answers only without one")
check(near_counts["discrete_in_reach"] > 500,
      "the Near cases include many with a discrete snap in reach (Near must not win)")
check(near_counts["near_wins"] > 200,
      "the Near cases include many with no discrete snap in reach (Near answers)")

# The scalar Near twin is retired: Near without the native batch, or with a batch
# that answers None, is refused by name rather than computed in Python.
for refused_batch in (None, lambda _polylines, _mouse: None):
    refused_project, refused_hooks = hooks(views[1][2], views[1][1])
    try:
        osnap.best_on_screen(targets, (4.0, 1.0, 0.0), (S.NEAR,), refused_project,
                             RADIUS, plane, **dict(refused_hooks, project_near_batch=refused_batch))
    except native_selection.SelectionCoreUnavailable:
        refused = True
    else:
        refused = False
    check(refused, "Near without a native projected batch is refused by name "
          f"({'no batch' if refused_batch is None else 'batch answered None'})")

# The digests must be able to see a Near-priority change. Let Near compete with the
# discrete snaps and require a difference from the frozen answers.
saved_rule = osnap.NEAR_IS_FALLBACK
osnap.NEAR_IS_FALLBACK = False
try:
    mutant_counts, mutant_differ = near_differential()
finally:
    osnap.NEAR_IS_FALLBACK = saved_rule
print(f"  Near as a competitor (mutation): {mutant_counts}, differ {mutant_differ}")
check(mutant_differ and mutant_counts["near_beats_discrete"] > 0,
      "mutation witness: with NEAR_IS_FALLBACK=False the Near digests detect the change")
check(osnap.NEAR_IS_FALLBACK is saved_rule, "NEAR_IS_FALLBACK is restored after the mutation")

failed = [label for ok, label in checks if not ok]
print(f"\n{len(checks) - len(failed)}/{len(checks)} checks passed")
if failed:
    raise SystemExit(1)
