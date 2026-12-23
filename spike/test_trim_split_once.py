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

# Rust (curvex_cut_policy.rs) picks the samples worth a closest-point search and decides what
# is an overlap; its own tests hold the rules. Here: the host asks once, for those only.
def overlap_queries(a, b):
    with mock.patch.object(nearest.PreparedCurve, "closest_many", autospec=True,
                           side_effect=nearest.PreparedCurve.closest_many) as asked:
        hits = intersect.curve_curve(a, b)
    return hits, [len(call.args[1]) for call in asked.call_args_list]


far = wave_a.Duplicate()
far.Translate(r3.Vector3d(0, 40, 0))
check(overlap_queries(wave_a, far) == ([], []),
      "a pair whose boxes are 40 units apart is never searched")
rect = r3.PolylineCurve([r3.Point3d(*p) for p in (
    (2, -1, 0), (9, -1, 0), (9, 1.5, 0), (2, 1.5, 0), (2, -1, 0))])
# x runs 0..12 over the domain 0..12, so samples fall every 0.1 and 2..9 is on the edge.
through = r3.LineCurve(r3.Point3d(0, -1, 0), r3.Point3d(12, -1, 0))
hits, asked = overlap_queries(through, rect)
check(len(hits) == 1 and hits[0].overlap and asked == [71]
      and math.dist((hits[0].t_a, hits[0].t_a_end), (2, 9)) < 1e-12
      and math.dist(hits[0].point, (2, -1, 0)) < 1e-12
      and [round(rect.PointAt(t).X, 9) for t in (hits[0].t_b, hits[0].t_b_end)] == [2, 9],
      "a line along a Rectangle edge overlaps it for exactly that edge", f"{hits} {asked}")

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
