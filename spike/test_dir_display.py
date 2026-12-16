#!/usr/bin/env python3
"""`Dir` (BH-0024): selecting SHOWS directions; a click flips; Enter ends; one Undo.

Run:
  scripts/run_suite.sh spike/test_dir_display.py

Reference (help commands/dir.htm, MEASURED): "Select objects. Arrows show the directions on
curves or normal directions on surfaces. If a single object is selected, move the cursor on
the object to inspect the direction at the cursor location. Click the mouse button on an
object to flip (reverse) the direction for that object."

Drives the REAL registered command on a real NarwhalContext and its native history (only the
Blender display hooks are stubbed). Expected arrow directions are worked out by hand from the
fixtures (a +X line, a +Z plane, a cylinder wall whose outward normal is radial), never from
the Rust arrows themselves.
"""
import importlib.util
import math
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
    spec = importlib.util.spec_from_file_location(name, os.path.join(ADDON, relpath))
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


bridge = _load("narwhal3d.bridge", "bridge.py")
model = _load("narwhal3d.model", "model.py")
_load("narwhal3d.options", "options.py")
commands = _load("narwhal3d.commands", "commands.py")
preview = _load("narwhal3d.preview", "preview.py")
from narwhal3d.kernel import occt_backend as occt  # noqa: E402

bridge.refresh_display_objects = lambda ctx, changes: True
bridge.note_display_changed = lambda names, removed=False: None

checks, failures = 0, []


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


def start(ctx, names):
    cmd = type(commands.COMMANDS["dir"])()
    cmd.begin(ctx)
    for n in names:
        cmd.feed(n, ctx)
    msg, done = cmd.feed("", ctx)
    return cmd, msg, done


def ends(c):
    return tuple(round(v, 9) + 0.0 for p in (c.PointAtStart, c.PointAtEnd) for v in (p.X, p.Y, p.Z))


def arrow_vectors(arrows):
    return [tuple(a[1][k] - a[0][k] for k in range(3)) for a in arrows]


def plane_srf():
    ps = r3.PlaneSurface(r3.Plane.WorldXY(), r3.Interval(0.0, 4.0), r3.Interval(0.0, 4.0))
    return r3.Brep.CreateFromSurface(ps)


def undo_depth(ctx):
    return len(ctx.undo.undo_names())


print("1. Selecting shows arrows and flips NOTHING (the BH-0024 defect)")
ctx = real_ctx()
ctx.model.add_object(bridge.make_line((0, 0, 0), (4, 0, 0)), "L1")
ctx.model.add_object(plane_srf(), "S1")
ctx.model.add_object(bridge.make_arc((0, 0, 0), (3, 3, 0), (6, 0, 0)), "A1")
line0 = ends(ctx.geom_by_name("L1"))
depth0 = undo_depth(ctx)
cmd, msg, done = start(ctx, ["L1"])
check(not done and cmd.step_index == 1 and "click an object to flip" in (msg or ""),
      f"Enter after selecting waits at the flip prompt ({msg!r})")
check(ends(ctx.geom_by_name("L1")) == line0, "the line is NOT reversed by selecting it")
check(undo_depth(ctx) == depth0, "selecting records no Undo step")
arrows = cmd.preview_lines()
vecs = arrow_vectors(arrows)
check(len(arrows) == commands.DirCmd.CURVE_ARROWS and all(len(a) == 10 for a in arrows),
      f"{commands.DirCmd.CURVE_ARROWS} arrows of 10 points each ({len(arrows)})")
check(all(v[0] > 0 and abs(v[1]) < 1e-12 and abs(v[2]) < 1e-12 for v in vecs),
      "every line arrow points +X (start -> end)")
bases = sorted(a[0][0] for a in arrows)
check(all(0 < b < 4 for b in bases) and abs(bases[0] - 0.25) < 1e-9 and abs(bases[-1] - 3.75) < 1e-9,
      f"arrows sit ON the line at cell centres, never at its ends ({bases[0]}..{bases[-1]})")
check(all(abs(math.hypot(*v) - 0.08 * 4.0) < 0.02 for v in vecs),
      "arrow length is 8% of the object's extent")
check(cmd._visible_options() and [o.name for o in cmd._visible_options()] == ["Flip"],
      "a single curve offers Flip only")

print("2. A click flips that object; the arrows follow; Enter ends")
msg, done = cmd.feed("L1", ctx)
check(not done and "L1: reversed" in (msg or "") and ends(ctx.geom_by_name("L1")) == line0[3:] + line0[:3],
      f"clicking L1 reverses it and Dir stays running ({msg!r})")
check(all(v[0] < 0 for v in arrow_vectors(cmd.preview_lines())), "arrows now point -X")
msg, done = cmd.feed("", ctx)
check(done and "1 object flipped" in (msg or ""), f"Enter ends Dir ({msg!r})")
check(undo_depth(ctx) == depth0 + 1, "one Undo record")
ctx.undo_last()
check(ends(ctx.geom_by_name("L1")) == line0, "Undo restores the line")

print("3. Several objects, several clicks: ONE Undo record for the session")
plane_n = (0.0, 0.0, 1.0)
cmd, msg, done = start(ctx, ["L1", "S1", "A1"])
svecs = arrow_vectors(cmd._samples["S1"]["arrows"])
check(len(svecs) == 9 and all(v[2] > 0 and abs(v[0]) < 1e-12 for v in svecs),
      "plane surface: 3x3 arrows along its +Z normal")
names = [o.name for o in cmd._visible_options()]
check(names[:1] == ["FlipAll"] and "FlipNormal" in names and "Flip" not in names,
      f"several objects incl. a surface offer FlipAll/FlipNormal ({names})")
depth = undo_depth(ctx)
cmd.feed("L1", ctx)
cmd.feed("S1", ctx)
check(all(v[2] < 0 for v in arrow_vectors(cmd._samples["S1"]["arrows"])),
      "after its click the surface arrows point -Z")
check(undo_depth(ctx) == depth, "no record is closed while Dir runs")
msg, done = cmd.feed("", ctx)
check(done and "2 objects flipped" in msg and undo_depth(ctx) == depth + 1,
      f"two clicks then Enter: one Undo record ({msg!r}, {undo_depth(ctx) - depth})")
ctx.undo_last()
g = ctx.geom_by_name("S1")
n = g.Faces[0].NormalAt(2, 2)
check(ends(ctx.geom_by_name("L1")) == line0 and (n.Z < 0) == g.Faces[0].OrientationIsReversed,
      "one Undo restores both the line and the surface")
check(not g.Faces[0].OrientationIsReversed, "surface back to +Z")

print("4. Options: FlipAll / FlipNormal act, Flip on many and U/V edits refuse by name")
cmd, msg, done = start(ctx, ["L1", "S1"])
m, _ = cmd.feed("Flip", ctx)
check("single object" in (m or "") and ends(ctx.geom_by_name("L1")) == line0,
      f"Flip with two objects refuses ({m!r})")
m, _ = cmd.feed("UReverse", ctx)
check("not implemented yet" in (m or ""), f"UReverse is refused by name ({m!r})")
m, _ = cmd.feed("FlipNormal", ctx)
check("S1: flipped" in (m or "") and "L1" not in (m or "")
      and ends(ctx.geom_by_name("L1")) == line0, f"FlipNormal flips the surface only ({m!r})")
m, _ = cmd.feed("FlipAll", ctx)
check("L1: reversed" in m and "S1: flipped" in m, f"FlipAll flips every object ({m!r})")
depth = undo_depth(ctx)
cmd.on_cancel()          # Esc ends the session; its flips stay and are one record
check(undo_depth(ctx) == depth + 1, "Esc closes the session's single Undo record")
ctx.undo_last()
check(ends(ctx.geom_by_name("L1")) == line0
      and not ctx.geom_by_name("S1").Faces[0].OrientationIsReversed,
      "one Undo reverts FlipNormal + FlipAll together")

print("5. Hover inspection (single object)")
cmd, msg, done = start(ctx, ["L1"])
check(cmd.inspect_target() == "L1", "a single selected object is inspected")
hover = preview.segments("Dir", cmd.args, (1.0, 0.05, 0.0), (0, 0, 0), cmd=cmd)
check(len(hover) == 1 and abs(hover[0][0][0] - 1.0) < 0.03 and hover[0][1][0] > hover[0][0][0]
      and abs(math.hypot(*arrow_vectors(hover)[0]) - 0.15 * 4.0) < 0.02,
      f"the hover arrow sits at the cursor's point and points +X ({hover[:1]})")
check(preview.segments("Dir", cmd.args, (1.0, 3.0, 0.0), (0, 0, 0), cmd=cmd) == [],
      "no hover arrow when the cursor is off the object")
cmd.feed("", ctx)
cmd2, _m, _d = start(ctx, ["L1", "A1"])
check(cmd2.inspect_target() is None, "several objects are not hover-inspected")
cmd2.feed("", ctx)

print("6. Exact master surfaces and solids")
if occt.available():
    wall = bridge.make_revolve(bridge.make_line((5, 0, 0), (5, 0, 10)), (0, 0, 0), (0, 0, 1))
    ctx.model.add_object(wall, "Wall")
    ctx.model.add_object(bridge.make_box((20, 0, 0), (24, 4, 0), 4.0), "Box")
    cmd, msg, done = start(ctx, ["Wall", "Box"])

    def radial_signs(name):
        out = []
        for a in cmd._samples[name]["arrows"]:
            (x, y, z), v = a[0], tuple(a[1][k] - a[0][k] for k in range(3))
            out.append((x * v[0] + y * v[1]) / (math.hypot(x, y) * math.hypot(*v)))
        return out

    w0 = radial_signs("Wall")
    on_wall = all(abs(math.hypot(a[0][0], a[0][1]) - 5.0) < 1e-9 for a in cmd._samples["Wall"]["arrows"])
    check(len(w0) == 9 and on_wall and all(abs(abs(s) - 1) < 1e-9 for s in w0) and len({s > 0 for s in w0}) == 1,
          "cylinder wall: 9 exact radial normals ON r=5, all one way")
    bx = cmd._samples["Box"]["arrows"]
    check(len(bx) == 54, f"a box shows 6 x 9 face normals ({len(bx)})")
    outward = 0
    for a in bx:
        c = (22.0, 2.0, 2.0)
        v = tuple(a[1][k] - a[0][k] for k in range(3))
        outward += sum((a[0][k] - c[k]) * v[k] for k in range(3)) > 0
    check(outward == 54, f"every box normal points OUT of the solid ({outward}/54)")
    m, _ = cmd.feed("Box", ctx)
    check("closed solid" in (m or ""), f"clicking a closed solid refuses by name ({m!r})")
    m, _ = cmd.feed("Wall", ctx)
    w1 = radial_signs("Wall")
    check("Wall: flipped" in (m or "") and all(a * b < 0 for a, b in zip(w0, w1)),
          f"clicking the wall flips its exact master and the arrows reverse ({m!r})")
    cmd.feed("", ctx)
else:
    check(False, "OCCT is required for the exact-master section")

print("7. Unsupported objects are dropped by name")
ctx.model.add_object(bridge.make_point((9, 9, 9)), "P1")
cmd, msg, done = start(ctx, ["P1"])
check(done and "nothing to show a direction on" in (msg or "") and "P1:" in msg,
      f"a point alone ends Dir with a named refusal ({msg!r})")

print()
print("=" * 60)
if failures:
    print(f"{len(failures)} of {checks} CHECKS FAILED:")
    for label in failures:
        print("  -", label)
    sys.exit(1)
print(f"DIR DISPLAY TESTS PASSED ({checks} checks)")
