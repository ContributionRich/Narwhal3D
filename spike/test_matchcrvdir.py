#!/usr/bin/env python3
"""`MatchCrvDir`: curves are reversed to run the way a reference curve runs.

Run:
  scripts/run_suite.sh spike/test_matchcrvdir.py

Drives the REAL registered command on a real NarwhalContext and its native history
(only the Blender display hooks are stubbed). Expected directions are worked out by hand
from the curves' coordinates, and the orientation of the circles is measured with an
independent shoelace sum, never with the native decision.

Covered: open curves by chord; closed curves by orientation; the reference skipped when it
is also a target; an analytic master or an open/closed mix refuses the whole run with nothing
changed; one Undo and one Redo; save and reload; a missing native library refuses by name.
"""
import importlib.util
import tempfile
import os
import sys
import types

import rhino3dm as r3

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ADDON = os.path.join(ROOT, "narwhal3d")
pkg = types.ModuleType("narwhal3d")
pkg.__path__ = [ADDON]
pkg.__package__ = "narwhal3d"
sys.modules["narwhal3d"] = pkg


def _load(name, relpath):
    path = os.path.join(ADDON, relpath)
    spec = importlib.util.spec_from_file_location(name, path)
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


bridge = _load("narwhal3d.bridge", "bridge.py")
model = _load("narwhal3d.model", "model.py")
_load("narwhal3d.options", "options.py")
commands = _load("narwhal3d.commands", "commands.py")
bridge.refresh_display_objects = lambda ctx, changes: True   # no display to refresh


import narwhal3d.native_curve_direction as native_curve_direction

checks = 0
failures = []


def check(cond, label):
    global checks
    checks += 1
    print(("  ok   " if cond else "  FAIL ") + label)
    if not cond:
        failures.append(label)


def real_ctx():
    ctx = commands.NarwhalContext(model.NarwhalModel())
    ctx.selected_objects = lambda: []
    ctx.rebuild_display = lambda: None
    ctx.select_by_names = lambda names: None
    return ctx


def run(ctx, reference, targets):
    cmd = type(commands.COMMANDS["matchcrvdir"])()
    cmd.begin(ctx)
    cmd.feed(reference, ctx)
    for name in targets:
        cmd.feed(name, ctx)
    return cmd.feed("", ctx)


def start(ctx, name):
    p = ctx.geom_by_name(name).PointAtStart
    return (round(p.X, 9) + 0.0, round(p.Y, 9) + 0.0, round(p.Z, 9) + 0.0)


def turns_counter_clockwise(curve):
    """Sign of the shoelace sum over 64 samples (independent of the native decision)."""
    t0, t1 = curve.Domain.T0, curve.Domain.T1
    pts = [curve.PointAt(t0 + (t1 - t0) * i / 64) for i in range(64)]
    area = sum(a.X * b.Y - b.X * a.Y for a, b in zip(pts, pts[1:] + pts[:1]))
    return area > 0


def lines_doc():
    ctx = real_ctx()
    for name, (a, b) in {"Ref": ((0, 0, 0), (10, 0, 0)), "A": ((5, 1, 0), (0, 1, 0)),
                         "B": ((0, 2, 0), (5, 2, 0))}.items():
        ctx.model.add_object(bridge.make_line(a, b), name)
    return ctx


print("Open curves: chord against chord")
ctx = lines_doc()
depth = len(ctx.undo._undo)
msg, done = run(ctx, "Ref", ["A", "B"])
check(done and msg == "MatchCrvDir: 1 curve reversed, 1 already matching", f"report ({msg!r})")
check(start(ctx, "A") == (0, 1, 0) and start(ctx, "B") == (0, 2, 0) and start(ctx, "Ref") == (0, 0, 0),
      "A (5,1,0)->(0,1,0) now starts at (0,1,0); B and the reference are untouched")
check(len(ctx.undo._undo) == depth + 1, "one Undo record for the whole run")
ctx.undo_last()
check(start(ctx, "A") == (5, 1, 0) and start(ctx, "B") == (0, 2, 0), "one Undo restores A's direction")
ctx.redo_last()
check(start(ctx, "A") == (0, 1, 0), "Redo reverses it again")
fd, tmp = tempfile.mkstemp(suffix=".3dm")
os.close(fd)
try:
    ctx.model.file.Write(tmp, 8)
    reloaded = r3.File3dm.Read(tmp)
    a = next(o for o in reloaded.Objects if o.Attributes.Name == "A").Geometry.PointAtStart
    check((round(a.X, 9), round(a.Y, 9)) == (0.0, 1.0), "save and reload keep the new start point")
finally:
    os.remove(tmp)

print()
print("Nothing to reverse, the reference among the targets")
ctx = lines_doc()
depth = len(ctx.undo._undo)
msg, done = run(ctx, "Ref", ["B", "Ref"])
check(msg == "MatchCrvDir: 0 curves reversed, 1 already matching" and start(ctx, "Ref") == (0, 0, 0)
      and len(ctx.undo._undo) == depth,
      f"the reference is skipped, nothing changes and no Undo step is recorded ({msg!r})")
msg, done = run(ctx, "Ref", ["Ref"])
check("no curves to change" in msg, f"only the reference selected: nothing to change ({msg!r})")

print()
print("Closed curves: orientation about the reference's plane")
ctx = real_ctx()
ctx.model.add_object(bridge.make_circle((0, 0, 0), 2.0), "RefC")
cw = bridge.make_circle((10, 0, 0), 2.0)
cw.Reverse()
ctx.model.add_object(cw, "Clockwise")
ctx.model.add_object(bridge.make_circle((20, 0, 0), 2.0), "Same")
check(turns_counter_clockwise(ctx.geom_by_name("RefC")) and not turns_counter_clockwise(ctx.geom_by_name("Clockwise")),
      "fixture: the reference runs counter-clockwise, the target clockwise")
msg, done = run(ctx, "RefC", ["Clockwise", "Same"])
check(msg == "MatchCrvDir: 1 curve reversed, 1 already matching"
      and turns_counter_clockwise(ctx.geom_by_name("Clockwise"))
      and turns_counter_clockwise(ctx.geom_by_name("Same")),
      f"the clockwise circle is flipped, the matching one left alone ({msg!r})")

print()
print("Refusals change nothing")
ctx = lines_doc()
ctx.model.add_object(bridge.make_circle((30, 0, 0), 2.0), "Loop")
depth = len(ctx.undo._undo)
msg, done = run(ctx, "Ref", ["A", "Loop"])
check("nothing changed -- 1 refused" in msg and "an open curve cannot be matched with a closed curve" in msg
      and start(ctx, "A") == (5, 1, 0) and len(ctx.undo._undo) == depth,
      f"an open reference with a closed target refuses the whole run ({msg!r})")
import narwhal3d.kernel as kernel

real_master_of = kernel.master_of
kernel.master_of = lambda geom: object() if abs(geom.PointAtStart.Y - 2.0) < 1e-9 else None
try:
    msg, done = run(ctx, "Ref", ["A", "B"])
finally:
    kernel.master_of = real_master_of
check("B: has an analytic master; Flip/Reverse of it is not implemented yet" in msg
      and start(ctx, "A") == (5, 1, 0) and start(ctx, "B") == (0, 2, 0) and len(ctx.undo._undo) == depth,
      f"a target with an analytic master refuses by name and A is NOT reversed either ({msg!r})")
msg, done = run(ctx, "Nope", ["A"])
check("Nope: no object by that name" in msg, f"an unknown reference is named ({msg!r})")

print()
print("A missing native library refuses by name")
old = os.environ.get("NARWHAL_PURE_CORE")
os.environ["NARWHAL_PURE_CORE"] = os.path.join(ROOT, "no-such-library.so")
try:
    try:
        native_curve_direction.must_reverse(False, [(0, 0, 0), (1, 0, 0), (2, 0, 0)],
                                            False, [(0, 0, 0), (1, 0, 0), (2, 0, 0)])
        raised = False
    except native_curve_direction.NativeCurveDirectionUnavailable:
        raised = True
finally:
    if old is None:
        os.environ.pop("NARWHAL_PURE_CORE", None)
    else:
        os.environ["NARWHAL_PURE_CORE"] = old
check(raised, "no library: NativeCurveDirectionUnavailable, no Python fallback")

print()
print("=" * 60)
if failures:
    print(f"{len(failures)} of {checks} CHECKS FAILED:")
    for label in failures:
        print("  -", label)
    sys.exit(1)
print(f"MATCHCRVDIR TESTS PASSED ({checks} checks)")
