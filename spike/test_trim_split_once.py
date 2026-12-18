#!/usr/bin/env python3
"""Focused check: a curve Trim intersects its target once, and keeps the old pieces.

Runs the real `TrimCmd.execute` against a minimal fake document. The synthetic fixture is
a line cut by two crossing lines, so the expected pieces are known exactly. The old
implementation split the curve twice (once to check it crosses, once to trim); the
intersection call count is the observable that tells the two apart.
"""
from __future__ import annotations

import math
from pathlib import Path
import sys
import types
from unittest import mock

import bpy  # noqa: F401 -- narwhal3d imports the UI, which needs bpy

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))

import rhino3dm as r3  # noqa: E402

from narwhal3d import analysis, bridge, commands, intersect  # noqa: E402

checks = 0
failures = []


def check(condition, label, detail=""):
    global checks
    checks += 1
    ok = bool(condition)
    print(f"  {'PASS' if ok else 'FAIL'}  {label}" + (f" ({detail})" if detail and not ok else ""))
    if not ok:
        failures.append(label)


def line(a, b):
    return r3.LineCurve(r3.Point3d(*a), r3.Point3d(*b))


class FakeContext:
    """The document surface TrimCmd and _replace_curve use, nothing more."""

    def __init__(self, objects):
        self.model = types.SimpleNamespace(
            file=types.SimpleNamespace(Objects=objects),
            object_id_by_name=lambda name: None)
        self.added = []

    def geom_by_name(self, name):
        for obj in self.model.file.Objects:
            if obj.Attributes.Name.lower() == name.lower():
                return obj.Geometry
        return None

    def note_change(self, name=None):
        return False

    def object_by_name(self, name):
        return None

    def add_geometry(self, geom, base_name, layer_index=None):
        self.added.append(geom)
        return len(self.added), f"{base_name} {len(self.added)}"


def scene_object(name, geom):
    return types.SimpleNamespace(
        Attributes=types.SimpleNamespace(Name=name, Mode=None, LayerIndex=0), Geometry=geom)


def ends(curve):
    a, b = curve.PointAtStart, curve.PointAtEnd
    return round(a.X, 6), round(b.X, 6)


def run_trim(objects, cutters, pick):
    ctx = FakeContext(objects)
    cmd = commands.TrimCmd()
    cmd.args = [cutters, pick]
    message, _done = cmd.execute(ctx)
    return message, ctx.added


target = line((0, 0, 0), (10, 0, 0))
cut_a = line((3, -1, 0), (3, 1, 0))
cut_b = line((7, -1, 0), (7, 1, 0))
pick = (1.0, 0.0, 0.0)
objects = [scene_object("Target", target), scene_object("CutA", cut_a),
           scene_object("CutB", cut_b)]

expected = bridge.trim_curve(target, [cut_a, cut_b], pick)
expected_ends = sorted(ends(c) for c in expected)

real_curve_curve = intersect.curve_curve
calls = []


def counting_curve_curve(a, b, *args, **kwargs):
    calls.append((a, b))
    return real_curve_curve(a, b, *args, **kwargs)


intersect.curve_curve = counting_curve_curve
try:
    calls.clear()
    message, added = run_trim(objects, ["CutA", "CutB"], pick)
finally:
    intersect.curve_curve = real_curve_curve

check(len(calls) == 2,
      "a curve Trim intersects the target once per cutter, not once to check and again to trim",
      f"{len(calls)} intersection call(s)")
check(sorted(ends(c) for c in added) == expected_ends,
      "the surviving pieces are exactly the pieces bridge.trim_curve keeps",
      f"got {sorted(ends(c) for c in added)}, want {expected_ends}")
# Report #128: Trim removes only the picked piece; the rest is ONE curve, not a piece
# per crossing (a leftover piece touching the cutters only at its ends could not be
# trimmed again).
check(expected_ends == [(3.0, 10.0)],
      "the fixture's closed-form remainder is the single curve [3,10]", repr(expected_ends))
check(message.startswith("Trimmed Target"), "the command reports the trimmed target", message)

intersect.curve_curve = counting_curve_curve
try:
    calls.clear()
    far = line((0, 50, 0), (10, 50, 0))
    refused, nothing = run_trim(
        [scene_object("Target", target), scene_object("Far", far)], ["Far"], pick)
finally:
    intersect.curve_curve = real_curve_curve
check(refused == "Trim: the cutting objects do not cross Target" and nothing == [],
      "cutters that miss the target are refused and change nothing", repr(refused))
check(len(calls) == 1, "the refusal path also intersects once", f"{len(calls)} call(s)")

# Report #156: picking the trim target walked the whole object table once per visible
# name (geom_by_name per name), O(objects^2) per pick -- ~1.2 s on the holder's 245-object
# document. The pick must cost a bounded number of table walks, whatever the object count.
class CountingTable(list):
    walks = 0

    def __iter__(self):
        CountingTable.walks += 1
        return super().__iter__()


crowd = CountingTable([scene_object("Target", target), scene_object("CutA", cut_a),
                       scene_object("CutB", cut_b)]
                      + [scene_object(f"Far{i}", line((0, 100 + i, 0), (1, 100 + i, 0)))
                         for i in range(80)])
CountingTable.walks = 0
walk_msg, walk_added = run_trim(crowd, ["CutA", "CutB"], pick)
check(walk_msg.startswith("Trimmed Target") and CountingTable.walks <= 10,
      "a Trim pick walks the object table a bounded number of times, not once per object",
      f"{CountingTable.walks} walk(s); {walk_msg}")

# Operand preparation. The overlap test asks one operand ~120 closest-point questions. Each
# used to pack that operand again for the native search; one PreparedCurve packs it once.
# The pack count is the observable; a mutant that drops the prepared operand packs per question.
from narwhal3d import nearest  # noqa: E402

wave_a = r3.NurbsCurve.Create(False, 3, [r3.Point3d(0, 0, 0), r3.Point3d(3, 4, 0),
                                         r3.Point3d(6, -3, 0), r3.Point3d(10, 2, 0)])
wave_b = r3.NurbsCurve.Create(False, 3, [r3.Point3d(0, 6, 0), r3.Point3d(3, 9, 0),
                                         r3.Point3d(6, 2, 0), r3.Point3d(10, 7, 0)])

# A copy shifted 0.0005 is inside the other's box along its whole length but 500x beyond the
# tolerance, so every sample must be solved (the box prune cannot skip them).
near_copy = wave_a.Duplicate()
near_copy.Translate(r3.Vector3d(0, 0.0005, 0))

real_pack = nearest._native_pack
packs = []


def counting_pack(curve):
    packs.append(curve)
    return real_pack(curve)


nearest._native_pack = counting_pack
try:
    packs.clear()
    prepared_hits = [repr(x) for x in intersect.curve_curve(wave_a, near_copy)]
    prepared_packs = len(packs)
finally:
    nearest._native_pack = real_pack

check(prepared_packs <= 2,
      "overlap detection packs the operand once, not once per closest query",
      f"{prepared_packs} pack(s)")
# The unprepared per-query route was retired (90cb15d3): overlap detection always packs
# its operand once, so there is no second path to compare against.


# --- Exact pruning and early exits. Each is held against the behaviour it replaced. ------

counts = {"dist": 0}
real_distances = intersect._distances
real_beyond = intersect._beyond_box


def counting_distances(curve, points, prepared):
    counts["dist"] += len(points)          # one closest-point solve per queried sample
    return real_distances(curve, points, prepared)


# The Newton fixed-point exit is the Rust recursion's now: curvex.rs
# newton_stops_at_a_fixed_point_with_the_same_answer holds it.

# Overlap prune: a far pair is never solved, and a near pair keeps every hit it had before.
far = wave_a.Duplicate()
far.Translate(r3.Vector3d(0, 40, 0))
intersect._distances = counting_distances
try:
    counts["dist"] = 0
    far_hits = intersect.curve_curve(wave_a, far)
    far_solves = counts["dist"]
    counts["dist"] = 0
    pruned_hits = [repr(x) for x in intersect.curve_curve(wave_a, wave_b)]
    pruned_solves = counts["dist"]
    intersect._beyond_box = lambda *args: False
    try:
        unpruned_hits = [repr(x) for x in intersect.curve_curve(wave_a, wave_b)]
    finally:
        intersect._beyond_box = real_beyond
finally:
    intersect._distances = real_distances
check(far_hits == [] and far_solves == 0,
      "a pair whose boxes are 40 units apart is never solved sample by sample",
      f"{far_solves} solve(s)")
check(pruned_hits == unpruned_hits and pruned_solves > 0,
      "the overlap prune keeps every hit the unpruned search reports",
      f"pruned solves {pruned_solves}, hits equal={pruned_hits == unpruned_hits}")


# The overlap test samples `a` in Rust and asks the closest points in one batch: the same
# answer as the per-sample loop it replaced (frozen here), on every kind of target.
def legacy_detect_overlap(a, b, tol, samples=120, run=3):
    da = a.Domain
    prepared = intersect._prepared(b)
    box = b.GetBoundingBox()
    lo, hi = box.Min, box.Max
    on = []
    for i in range(samples + 1):
        t = da.T0 + (da.T1 - da.T0) * i / samples
        p = a.PointAt(t)
        if (p.X < lo.X - tol or p.X > hi.X + tol or p.Y < lo.Y - tol or p.Y > hi.Y + tol
                or p.Z < lo.Z - tol or p.Z > hi.Z + tol):
            on.append(False)
            continue
        on.append(intersect._dist_point_to_curve(b, (p.X, p.Y, p.Z), prepared=prepared) <= tol)
    best_i = best_len = cur_i = cur_len = 0
    for i, flag in enumerate(on):
        if flag:
            if cur_len == 0:
                cur_i = i
            cur_len += 1
            if cur_len > best_len:
                best_len, best_i = cur_len, cur_i
        else:
            cur_len = 0
    if best_len < run:
        return None
    t0 = da.T0 + (da.T1 - da.T0) * best_i / samples
    t1 = da.T0 + (da.T1 - da.T0) * (best_i + best_len - 1) / samples
    pa0, pa1 = a.PointAt(t0), a.PointAt(t1)
    tb0 = intersect._closest_param(b, (pa0.X, pa0.Y, pa0.Z), prepared=prepared)
    tb1 = intersect._closest_param(b, (pa1.X, pa1.Y, pa1.Z), prepared=prepared)
    return intersect.CurveX((pa0.X, pa0.Y, pa0.Z), t0, tb0, overlap=True,
                            t_a_end=t1, t_b_end=tb1)


def overlap_fields(x):
    return None if x is None else (x.point, x.t_a, x.t_b, x.overlap, x.t_a_end, x.t_b_end)


def pts(*ps):
    return [r3.Point3d(*p) for p in ps]


long_wave = r3.NurbsCurve.Create(False, 3, pts(*[(i, math.sin(0.9 * i) * 2, 0) for i in range(12)]))
part = long_wave.Trim(2.0, 5.5)            # lies on long_wave: an overlap
rect = r3.PolylineCurve(pts((2, -1, 0), (9, -1, 0), (9, 1.5, 0), (2, 1.5, 0), (2, -1, 0)))
circle = r3.NurbsCurve.CreateFromCircle(r3.Circle(r3.Point3d(5, 0, 0), 2))
arc_part = circle.Trim(0.5, 2.0)
edge = r3.LineCurve(r3.Point3d(3, -1, 0), r3.Point3d(8, -1, 0))
overlap_pairs = [("a cubic piece on its cubic", part, long_wave),
                 ("a cubic on a piece of itself", long_wave, part),
                 ("a crossing pair", wave_a, wave_b),
                 ("a Rectangle on a cubic", rect, long_wave),
                 ("a line on a Rectangle edge", edge, rect),
                 ("a Rectangle on its edge line", rect, edge),
                 ("an arc on its circle", arc_part, circle),
                 ("a cubic on a circle", long_wave, circle)]
native_nearest = intersect._nearest()._native_module()
for label, a, b in overlap_pairs:
    with mock.patch.object(native_nearest, "search_many",
                           wraps=native_nearest.search_many) as batch:
        got = intersect._detect_overlap(a, b, 1e-6)
    batched = batch.call_count
    want = legacy_detect_overlap(a, b, 1e-6)
    general = b.TryGetCircle() is None and b.TryGetArc() is None and not b.IsLinear()
    check(overlap_fields(got) == overlap_fields(want)
          and (batched == 1 or not general or isinstance(b, r3.PolylineCurve)),
          f"overlap test, {label}: the per-sample loop's answer "
          f"({'overlap' if want else 'none'}; {batched} batch call(s))")
# The sampled fallback was retired (90cb15d3): every query goes to the native batch, and a
# refusal (a degenerate domain included) raises by name instead of being re-answered.
class StubPrepared:
    def __init__(self, refuse=False):
        self.many = self.one = 0
        self.refuse = refuse

    def closest_many(self, points, tolerance=None):
        self.many += 1
        if self.refuse:
            raise RuntimeError("refused")
        return [types.SimpleNamespace(distance=5.0, t=0.0) for _ in points]

    def closest(self, p, tolerance=None):
        self.one += 1
        return types.SimpleNamespace(distance=7.0, t=0.0)


stub = StubPrepared()
answer = intersect._distances(long_wave, [(0.0, 0.0, 0.0), (1.0, 0.0, 0.0)], stub)
check(answer == [5.0, 5.0] and (stub.many, stub.one) == (1, 0),
      "the distances come from one native batch, never a per-sample route")
stub = StubPrepared(refuse=True)
try:
    intersect._distances(long_wave, [(0.0, 0.0, 0.0), (1.0, 0.0, 0.0)], stub)
    refused = False
except RuntimeError:
    refused = True
check(refused and (stub.many, stub.one) == (1, 0),
      "a refused batch raises by name; nothing answers it from another route")
stub = StubPrepared()
check(intersect._distances(long_wave, [], stub) == [] and stub.many == 0,
      "no batch is asked for an empty query list")

# Boundary samples remain inside the box at EXACTLY tolerance; one ULP farther
# is outside. Batching must not change the strict prune inequalities.
for axis in range(3):
    for boundary,direction in [(-.125,-math.inf),(1.125,math.inf)]:
        point=[.5,.5,.5]; point[axis]=boundary
        box=((0.,0.,0.),(1.,1.,1.))
        check(not intersect._beyond_box(point,box,.125),
              f"overlap prune includes axis {axis} at tolerance boundary {boundary}")
        point[axis]=math.nextafter(boundary,direction)
        check(intersect._beyond_box(point,box,.125),
              f"overlap prune excludes axis {axis} one ULP outside {boundary}")

# The pick threshold: decided from bounds, it must equal the tight-box test on every side.
pick_curve = wave_a
size_lo, size_hi = analysis.bounding_box(pick_curve)
tight = math.dist((size_lo.X, size_lo.Y, size_lo.Z), (size_hi.X, size_hi.Y, size_hi.Z))
threshold = max(0.05 * tight, 1e-9)
pick_mismatch = []
for d in (0.0, 0.5 * threshold, 0.999 * threshold, 1.001 * threshold, 2.0 * threshold, 10.0):
    if commands._within_pick_range(pick_curve, d, 0.05) != (d <= threshold):
        pick_mismatch.append(d)
check(not pick_mismatch, "the pick range agrees with the tight-box threshold on both sides",
      repr(pick_mismatch))

real_bounding = analysis.bounding_box
box_calls = []


def counting_bounding(geom):
    box_calls.append(1)
    return real_bounding(geom)


analysis.bounding_box = counting_bounding
try:
    commands._within_pick_range(pick_curve, 0.0, 0.05)
    commands._within_pick_range(pick_curve, 10.0, 0.05)
finally:
    analysis.bounding_box = real_bounding
check(not box_calls, "a clear hit or a clear miss never measures the tight box",
      f"{len(box_calls)} tight-box measurement(s)")

# Native Trim (command_core, the default; NARWHAL_PYTHON_TRIM=1 reverts): the session owns
# the steps, the cut parameters and the piece under the pick; the host picks the object, cuts
# the kept spans from the curve itself (its class kept) and the session continues.
import os  # noqa: E402

from narwhal3d import coords  # noqa: E402


class NativeContext(FakeContext):
    """FakeContext whose document really replaces objects and advances a revision."""

    def __init__(self, objects):
        super().__init__(list(objects))
        self.revision = 0
        objs = self.model.file.Objects

        def remove_object(name):
            objs[:] = [o for o in objs if o.Attributes.Name.lower() != name.lower()]
            self.revision += 1

        self.model.object_id_by_name = lambda name: name if self.geom_by_name(name) else None
        self.model.remove_object = remove_object
        self.model.snapshot = lambda: None
        self.model.object_registry_revision = lambda: {"revision": self.revision}

    def add_geometry(self, geom, base_name, layer_index=None):
        oid, display = super().add_geometry(geom, base_name, layer_index)
        self.model.file.Objects.append(scene_object(display, geom))
        self.revision += 1
        return oid, display


def native_feed(cmd, ctx, *lines):
    out = None
    for text in lines:
        if isinstance(text, tuple):
            text = coords.format_world(text)
        out = cmd.feed(text, ctx)
    return out


def arc_circle(r):
    return r3.ArcCurve.CreateFromCircle(r3.Circle(r3.Point3d(0, 0, 0), r))


ctx = NativeContext([scene_object("Target", line((0, 0, 0), (10, 0, 0))),
                     scene_object("CutA", line((3, -1, 0), (3, 1, 0))),
                     scene_object("CutB", line((7, -1, 0), (7, 1, 0)))])
cmd = commands.TrimCmd()
cmd.begin(ctx)
check(cmd._native is not None, "native Trim is the default")
msg, done = native_feed(cmd, ctx, "CutA", "CutB", "", (5.0, 0.1, 0.0))
kept = sorted(ends(c) for c in ctx.added)
check(not done and msg.startswith("Trimmed Target -> Curve 1, Curve 2 | pick (5.000, 0.100"),
      "native: a middle pick trims and the command continues", repr(msg))
check(kept == [(0.0, 3.0), (7.0, 10.0)] and all(isinstance(c, r3.LineCurve) for c in ctx.added),
      "native: both outer spans stay, cut from the line itself", repr(kept))
check(ctx.geom_by_name("Target") is None, "native: the trimmed curve is replaced")
check(cmd.step_index == 1 and cmd.args[0] == ["CutA", "CutB"] and cmd._trimmed == 1,
      "native: the viewport mirror (step, cutters, count) follows the session", repr(cmd.args))
check("Press Enter when done" in cmd.prompt, "native: the prompt asks for Enter after a trim",
      cmd.prompt)
msg, done = native_feed(cmd, ctx, (50.0, 50.0, 0.0))
check(not done and msg.startswith("Trim: that point is not on a curve")
      and msg.endswith("would facet it"), "native: nothing under the pick is refused by name",
      repr(msg))
msg, done = native_feed(cmd, ctx, "")
check(done and msg == "Trimmed 1 time(s)", "native: Enter ends with the count", repr(msg))

# A circle (an ArcCurve) cut by a diameter: ONE exact curve joined across the seam remains.
ctx = NativeContext([scene_object("O", arc_circle(5.0)),
                     scene_object("V", line((0, -8, 0), (0, 8, 0)))])
cmd = commands.TrimCmd()
cmd.begin(ctx)
msg, done = native_feed(cmd, ctx, "V", "", (-5.0, 0.0, 0.0))
rest = ctx.added
segs = [rest[0].SegmentCurve(i) for i in range(rest[0].SegmentCount)] if rest else []
check(len(rest) == 1 and isinstance(rest[0], r3.PolyCurve) and len(segs) == 2
      and all(isinstance(s, r3.ArcCurve) and abs(s.Radius - 5.0) <= 1e-12 for s in segs)
      and abs(sum(s.AngleRadians for s in segs) - math.pi) <= 1e-12,
      "native: a closed curve keeps one exact arc curve (half the circle) joined across its seam",
      repr([type(c).__name__ for c in rest + segs]))
p0, p1 = (rest[0].PointAtStart, rest[0].PointAtEnd) if rest else (None, None)
check(rest and abs(p0.Y + 5.0) <= 1e-9 and abs(p1.Y - 5.0) <= 1e-9 and p0.X > -1e-9,
      "native: the kept half runs (0,-5) -> (5,0) -> (0,5)", repr((p0, p1)))

# A trimmed cutting object keeps cutting as its piece. (A bare "A" would answer the
# ApparentIntersections option, so the curves have longer names.)
ctx = NativeContext([scene_object("Rail", line((0, 0, 0), (10, 0, 0))),
                     scene_object("Post", line((5, -5, 0), (5, 5, 0)))])
cmd = commands.TrimCmd()
cmd.begin(ctx)
msg, done = native_feed(cmd, ctx, "Rail", "Post", "", (8.0, 0.0, 0.0))
check(not done and cmd.args[0] == ["Post", "Curve 1"], "native: the trimmed cutter's piece cuts",
      repr((msg, cmd.args)))
msg, done = native_feed(cmd, ctx, (5.0, 3.0, 0.0))
last = ctx.added[-1]
check(not done and msg.startswith("Trimmed Post -> Curve 2")
      and abs(last.PointAtStart.Y + 5.0) <= 1e-12 and abs(last.PointAtEnd.Y) <= 1e-9,
      "native: Post is trimmed by Rail's piece, (5,-5) -> (5,0) remains", repr(msg))

# Revert switch: the Python protocol.
os.environ[commands.PYTHON_TRIM_ENV] = "1"
try:
    cmd = commands.TrimCmd()
    cmd.begin(types.SimpleNamespace(model=None))
    check(cmd._native is None, "revert switch: NARWHAL_PYTHON_TRIM=1 runs the Python protocol")
finally:
    del os.environ[commands.PYTHON_TRIM_ENV]

if failures:
    raise SystemExit(f"FAIL: {len(failures)}/{checks}: {failures}")
print(f"\n{checks}/{checks} Trim split-once checks passed")
