#!/usr/bin/env python3
"""the remaining selection-driven commands ASK for their first input.

Run:
  tools/blender-5.2.2-linux-x64/5.2/python/bin/python3.13 spike/test_t117.py

REPORTED: "command behavior seems wrong ... it should either
take whatever i have selected as the first command, or ask for input."

fixed five pure-selection commands (Delete/Hide/Lock/PointsOn/PointsOff).
does the rest that read `ctx.selected_objects()` but could not prompt:
Rotate, Scale, Array, ArrayPolar, Mirror (selection + geometry inputs), and
Join, Explode, Divide (selection, like Delete). Each gains a LEADING
`objects_multi` set-step with `preselect_names=1` and `cancel_on_empty_set=True`.

**The mechanism change that makes selection+geometry commands work.** An
`objects_multi` step used to CLEAR the selection after confirming a set (so a
two-set Boolean's second set starts empty). That clear now fires ONLY before
ANOTHER selection step -- so a transform's leading object step keeps the
selection LIVE through its point/number steps, and `execute` reads it unchanged.
This suite pins that invariant directly.

MEASURED "Select" lines (the command reference):
  Rotate "Select the objects."  Scale "Select objects."  Array "Select the
  objects."  ArrayPolar "Select the objects."  Mirror "Select the objects."
  Join "Select the objects ... to join ... press Enter."  Explode "Select
  objects."  Divide "Select curves."

`Scale.execute` and `Rotate.execute` bake through `bpy`
(`_apply_transform_to_selection`; Scale also reads `bound_box`), so Scale is
flow-tested only and Rotate's transform helper is patched. Mirror/Array/
ArrayPolar/Divide `execute` are bpy-free (rhino3dm `Duplicate`/`Transform`,
sampling + the pure `divide` math), so they run for real -- which is what
catches an arg-index misalignment from prepending the object step. The real
Blender bake of Array/ArrayPolar/Mirror is also covered by spike/addon_e2e.py.
"""
import importlib.util
import math
import os
import sys
import types

import rhino3dm as r3
import os as _os_transforms  # noqa: E402
# The transform family is native by default; this suite drives the Python protocol (the
# NARWHAL_PYTHON_TRANSFORMS=1 revert path) because it inspects the Python step state on a fake context.
_os_transforms.environ.setdefault("NARWHAL_PYTHON_TRANSFORMS", "1")

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ADDON = os.path.join(ROOT, "narwhal3d")

_pkg = types.ModuleType("narwhal3d")
_pkg.__path__ = [ADDON]
_pkg.__package__ = "narwhal3d"
sys.modules["narwhal3d"] = _pkg


def _load(name, relpath):
    path = os.path.join(ADDON, relpath)
    spec = importlib.util.spec_from_file_location(name, path)
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


bridge = _load("narwhal3d.bridge", "bridge.py")
_load("narwhal3d.options", "options.py")
cplane = _load("narwhal3d.cplane", "cplane.py")
_load("narwhal3d.osnap", "osnap.py")
_load("narwhal3d.coords", "coords.py")
_load("narwhal3d.gumball", "gumball.py")
_load("narwhal3d.undo", "undo.py")
_load("narwhal3d.named_cplanes", "named_cplanes.py")
model = _load("narwhal3d.model", "model.py")
commands = _load("narwhal3d.commands", "commands.py")

checks = 0
failures = []


def check(cond, label):
    global checks
    checks += 1
    if cond:
        print(f"  ok   {label}")
    else:
        print(f"  FAIL {label}")
        failures.append(label)


class FakeObj:
    def __init__(self, name):
        self.name = name


class FakeCtx:
    """A NarwhalContext stand-in for a selection-driven command, headless."""

    def __init__(self):
        self.model = model.NarwhalModel()
        self._selected = []
        self.changes = []
        self.added = []

    def begin_undo(self, name):
        return None

    def end_undo(self):
        return None

    def add_input(self, geom, name, layer_index=0):
        """Place a document object and select it."""
        self.model.add_object(geom, name, layer_index)
        self._selected.append(name)
        return name

    def selected_objects(self):
        return [FakeObj(n) for n in self._selected]

    def select_by_names(self, names):
        self._selected = [str(n) for n in names]
        return list(self._selected)

    def geom_by_name(self, name):
        for obj in self.model.file.Objects:
            if (obj.Attributes.Name or "").lower() == name.lower():
                return obj.Geometry
        return None

    def object_by_name(self, name):
        return None                  # no Blender object headlessly

    def object_id_by_name(self, name):
        return self.model.object_id_by_name(name)

    def note_change(self, label=None):
        self.changes.append(label)

    def active_cplane(self):
        return None

    def add_geometry(self, geom, base_name, layer_index=0, attributes=None):
        display = f"{base_name}{len(self.added) + 1:02d}"
        self.model.add_object(geom, display, layer_index, attributes=attributes)
        self.added.append((geom, base_name, int(layer_index), display))
        return display, display


def fresh(key):
    import copy
    return copy.deepcopy(commands.COMMANDS[key])


def a_line(p0=(0, 0, 0), p1=(5, 0, 0)):
    return r3.LineCurve(r3.Point3d(*p0), r3.Point3d(*p1))


# The eight commands and the leading-prompt text each should show.
SPECS = [
    ("rotate", "Rotate", "select objects"),
    ("scale", "Scale", "select objects"),
    ("array", "Array", "select objects"),
    ("arraypolar", "ArrayPolar", "select objects"),
    ("mirror", "Mirror", "select objects"),
    ("join", "Join", "select objects"),
    ("explode", "Explode", "select objects"),
    ("divide", "Divide", "select curves"),
]


# ===========================================================================
print()
print("every one of the eight leads with an objects_multi set-step")
# ===========================================================================
for key, name, prompt in SPECS:
    cmd = fresh(key)
    k0 = cmd.steps[0][1] if cmd.steps else None
    check(k0 == commands.OBJECTS_MULTI,
          f"{name}: step 0 is an objects_multi set-step (got {k0!r})")
    check(cmd.preselect_names == 1 and cmd.cancel_on_empty_set is True,
          f"{name}: preselect_names=1 and cancel_on_empty_set=True")
    check(prompt in cmd.steps[0][0].lower(),
          f"{name}: the prompt names what it wants ({cmd.steps[0][0]!r})")


# ===========================================================================
print()
print("nothing selected: the command PROMPTS, and Enter cancels cleanly")
# ===========================================================================
for key, name, _prompt in SPECS:
    cmd = fresh(key)
    ctx = FakeCtx()                 # empty selection
    cmd.begin(ctx)
    at_object_step = (cmd.step_index == 0 and not cmd.args)
    check(at_object_step, f"{name}: with nothing selected it waits on the object step")
    msg, done = cmd.feed("", ctx)   # Enter / right-click with nothing picked
    check(done is True and "cancel" in (msg or "").lower(),
          f"{name}: an empty confirm cancels cleanly ({msg!r})")
    check(ctx.added == [] and ctx.changes == [],
          f"{name}: nothing was created or changed by the cancel")


# ===========================================================================
print()
print("a pre-selection is consumed AND stays live through to execute")
# ===========================================================================
for key, name, _prompt in SPECS:
    cmd = fresh(key)
    ctx = FakeCtx()
    ctx.add_input(a_line(), "L1")   # adds + selects L1
    cmd.begin(ctx)
    check(cmd.args and cmd.args[0] == ["L1"],
          f"{name}: begin consumed the pre-selection into the object step ({cmd.args[:1]})")
    # THE invariant: a following point/number step must NOT clear the selection.
    live = [o.name for o in ctx.selected_objects()]
    check(live == ["L1"],
          f"{name}: the selection stays live for execute (got {live})")


# ===========================================================================
print()
print("arg alignment: the bpy-free commands run for real after the object step")
# ===========================================================================

# -- Mirror: select, then two plane points -> one mirror image ---------------
cmd = fresh("mirror")
ctx = FakeCtx()
ctx.add_input(a_line((1, 0, 0), (4, 0, 0)), "L1")   # spans x [1,4]
cmd.begin(ctx)                                       # object step prefilled
cmd.feed("0,0,0", ctx)                               # plane point 1
msg, done = cmd.feed("0,5,0", ctx)                   # plane point 2 (mirror x=0)
check(done is True, f"Mirror: finishes after the two plane points ({msg!r})")
check(len(ctx.added) == 1, f"Mirror: one image created ({len(ctx.added)})")
if ctx.added:
    bb = ctx.added[0][0].GetBoundingBox()
    check(abs(bb.Min.X + 4) < 1e-6 and abs(bb.Max.X + 1) < 1e-6,
          f"Mirror: image mirrored across x=0 to [-4,-1] (X[{bb.Min.X:.3g},{bb.Max.X:.3g}])")

# -- Array: X/Y/Z counts, spacings, accept (MEASURED research_all_13 #006) ----------
cmd = fresh("array")
ctx = FakeCtx()
ctx.add_input(a_line((0, 0, 0), (1, 0, 0)), "L1")
cmd.begin(ctx)
for line in ("3", "1", "1", "10"):                   # X=3, Y=1, Z=1, X spacing 10
    cmd.feed(line, ctx)
check(cmd.prompt == "Press Enter to accept:", f"Array: then the accept prompt ({cmd.prompt!r})")
msg, done = cmd.feed("", ctx)
check(done is True, f"Array: Enter accepts ({msg!r})")
check(len(ctx.added) == 2, f"Array: 3 x 1 x 1 -> 2 copies ({len(ctx.added)})")

# a count below 1 is refused and asked again; 1 x 1 x 1 makes nothing
cmd = fresh("array")
ctx = FakeCtx()
ctx.add_input(a_line(), "L1")
cmd.begin(ctx)
msg, done = cmd.feed("0", ctx)
check(not done and msg == "Number must be bigger than or equal to 1",
      f"Array: a count of 0 is asked again ({msg!r})")
for line in ("1", "1", "1"):
    msg, done = cmd.feed(line, ctx)
msg, done = cmd.feed("", ctx)
check(ctx.added == [] and done and "only the original" in (msg or ""),
      f"Array: 1 x 1 x 1 creates nothing and says so ({msg!r})")

# -- ArrayPolar: center, count, axis -> count-1 copies -----------------------
cmd = fresh("arraypolar")
ctx = FakeCtx()
ctx.add_input(a_line((1, 0, 0), (2, 0, 0)), "L1")
cmd.begin(ctx)
cmd.feed("0,0,0", ctx)                               # center
cmd.feed("4", ctx)                                   # count
cmd.feed("", ctx)                                    # fill angle: Enter = 360
msg, done = cmd.feed("", ctx)                        # accept
check(done is True, f"ArrayPolar: finishes after center, count, fill, accept ({msg!r})")
check(len(ctx.added) == 3, f"ArrayPolar: count=4 -> 3 copies ({len(ctx.added)})")
check(len(ctx.added) == 3 and all(abs(a[0].PointAtStart.Z) < 1e-12 for a in ctx.added),
      "ArrayPolar: about the CPlane normal -- the copies stay in the Top plane")
# MEASURED (research_all_13 #007): Enter at the centre = CPlane origin; a count below 2
# is refused with the measured message and asked again; a non-whole count is asked again.
cmd = fresh("arraypolar")
ctx = FakeCtx()
ctx.add_input(a_line((1, 0, 0), (2, 0, 0)), "L1")
cmd.begin(ctx)
check(cmd.prompt.startswith("Center of polar array. Press Enter to use the CPlane origin"),
      f"ArrayPolar: the measured centre prompt ({cmd.prompt!r})")
cmd.feed("", ctx)
check(cmd.args[1:] == [(0.0, 0.0, 0.0)] and cmd.prompt.startswith("Number of items"),
      f"ArrayPolar: Enter takes the CPlane origin ({cmd.args[1:]})")
msg, done = cmd.feed("1", ctx)
check(not done and msg == "Number must be bigger than or equal to 2"
      and cmd.prompt.startswith("Number of items"), f"ArrayPolar: count 1 is asked again ({msg!r})")
msg, done = cmd.feed("2.5", ctx)
check(not done and msg is None and cmd.prompt.startswith("Number of items"),
      f"ArrayPolar: 2.5 is silently asked again ({msg!r})")
cmd.feed("3", ctx)
cmd.feed("", ctx)
msg, done = cmd.feed("", ctx)
check(done and len(ctx.added) == 2, f"ArrayPolar: then count 3 -> 2 copies ({msg!r})")

# -- Divide: select curves, then the segment count ---------------------------
cmd = fresh("divide")
ctx = FakeCtx()
ctx.add_input(a_line((0, 0, 0), (10, 0, 0)), "L1")
cmd.begin(ctx)
msg, done = cmd.feed("4", ctx)                        # 4 segments -> 5 points
check(done is True, f"Divide: finishes after the count ({msg!r})")
check(len(ctx.added) == 5, f"Divide: n=4 -> 5 point objects ({len(ctx.added)})")

# Divide's Length option relabels the number prompt (the native session owns the label)
cmd = fresh("divide")
ctx = FakeCtx()
ctx.add_input(a_line((0, 0, 0), (10, 0, 0)), "L1")
cmd.begin(ctx)
cmd.feed("Length", ctx)
check(cmd.prompt.startswith("Length") and cmd.steps[cmd.step_index][1] == "number",
      f"Divide: the Length option relabels the number prompt ({cmd.prompt!r})")
msg, done = cmd.feed("2.5", ctx)
check(done is True and len(ctx.added) == 5,
      f"Divide: Length=2.5 on a 10-unit line -> 5 points ({len(ctx.added)})")

# -- Divide Split / DeleteRemainder / MarkEnds / GroupOutput (#49) -------------


def divide_run(lines, curve=None):
    cmd = fresh("divide")
    ctx = FakeCtx()
    ctx.add_input(curve if curve is not None else a_line((0, 0, 0), (10, 0, 0)), "L1")
    cmd.begin(ctx)
    msg, done = None, False
    for line in lines:
        msg, done = cmd.feed(line, ctx)
        if done:
            break
    return ctx, msg, done


def curve_lengths(ctx):
    import importlib
    native_arclength = importlib.import_module("narwhal3d.native_arclength")
    return [native_arclength.length_of(g) for g, base, _l, _d in ctx.added if base == "Curve"]


ctx, msg, done = divide_run(["Split=Yes", "5"])
lens = curve_lengths(ctx)
check(done and len(lens) == 5 and all(abs(x - 2.0) < 1e-9 for x in lens)
      and ctx.geom_by_name("L1") is None and not any(b == "Divide" for _g, b, _l, _d in ctx.added),
      f"Divide Split, count 5 on a 10-unit line: five exact pieces of 2, the line replaced "
      f"({lens}, {msg!r})")

ctx, msg, done = divide_run(["Split=Yes", "DeleteRemainder=Yes", "Length", "3"])
lens = curve_lengths(ctx)
check(done and len(lens) == 3 and all(abs(x - 3.0) < 1e-9 for x in lens)
      and "deleted the shorter remainder" in msg,
      f"Divide Split Length 3 + DeleteRemainder: three pieces of 3, remainder deleted "
      f"({lens}, {msg!r})")
ctx, msg, done = divide_run(["Split=Yes", "Length", "3"])
lens = curve_lengths(ctx)
check(done and sorted(round(x, 9) for x in lens) == [1.0, 3.0, 3.0, 3.0],
      f"Divide Split Length 3 without DeleteRemainder keeps the 1-unit remainder ({lens})")
ctx, msg, done = divide_run(["Split=Yes", "DeleteRemainder=Yes", "5"])
check(done and len(curve_lengths(ctx)) == 5 and "deleted" not in msg,
      f"Divide Split by count never deletes a piece ({msg!r})")

circle = bridge.make_circle((0, 0, 0), 2.0)
ctx, msg, done = divide_run(["Split=Yes", "4"], circle)
lens = curve_lengths(ctx)
check(done and len(lens) == 4 and all(abs(x - math.pi) < 1e-6 for x in lens),
      f"Divide Split, count 4 on a closed circle: four equal arcs ({lens})")

ctx, msg, done = divide_run(["Split=Yes", "EqualChordLength", "3"])
lens = curve_lengths(ctx)
check(done and sorted(round(x, 9) for x in lens) == [1.0, 3.0, 3.0, 3.0]
      and ctx.geom_by_name("L1") is None,
      f"Divide Split with EqualChordLength 3 on 10-unit line keeps 1-unit remainder ({lens}, {msg!r})")

ctx, msg, done = divide_run(["Split=Yes", "DeleteRemainder=Yes", "EqualChordLength", "3"])
lens = curve_lengths(ctx)
check(done and len(lens) == 3 and all(abs(x - 3.0) < 1e-9 for x in lens)
      and "deleted the shorter remainder" in msg,
      f"Divide Split EqualChordLength 3 + DeleteRemainder drops remainder ({lens}, {msg!r})")

semi = r3.Arc(r3.Point3d(0, 0, 0), 10.0, math.pi).ToNurbsCurve()
ctx, msg, done = divide_run(["Split=Yes", "EqualChordLength", "5"], semi)
semi_pieces = [g for g, base, _l, _d in ctx.added if base == "Curve"]
semi_chords = [math.dist(
    (p.PointAtStart.X, p.PointAtStart.Y, p.PointAtStart.Z),
    (p.PointAtEnd.X, p.PointAtEnd.Y, p.PointAtEnd.Z),
) for p in semi_pieces]
semi_arc_total = sum(curve_lengths(ctx))
check(done and len(semi_pieces) == 7
      and all(abs(c - 5.0) < 1e-9 for c in semi_chords[:-1])
      and semi_chords[-1] < 5.0 - 1e-3
      and abs(semi_arc_total - 10.0 * math.pi) < 1e-9
      and all(p.ToNurbsCurve().IsRational and p.ToNurbsCurve().Degree == 2 for p in semi_pieces),
      f"Divide Split EqualChordLength 5 on r=10 semicircle preserves exact arcs & chords "
      f"({semi_chords}, total={semi_arc_total})")

ctx, msg, done = divide_run(["Split=Yes", "DeleteRemainder=Yes", "EqualChordLength", "5"], semi)
semi_del_pieces = [g for g, base, _l, _d in ctx.added if base == "Curve"]
semi_del_chords = [math.dist(
    (p.PointAtStart.X, p.PointAtStart.Y, p.PointAtStart.Z),
    (p.PointAtEnd.X, p.PointAtEnd.Y, p.PointAtEnd.Z),
) for p in semi_del_pieces]
check(done and len(semi_del_pieces) == 6
      and all(abs(c - 5.0) < 1e-9 for c in semi_del_chords)
      and "deleted the shorter remainder" in msg,
      f"Divide Split EqualChordLength 5 + DeleteRemainder on r=10 semicircle drops remainder "
      f"({semi_del_chords}, {msg!r})")

circle10 = bridge.make_circle((0, 0, 0), 10.0)
ctx, msg, done = divide_run(["Split=Yes", "EqualChordLength", "10"], circle10)
c10_pieces = [g for g, base, _l, _d in ctx.added if base == "Curve"]
c10_chords = [math.dist(
    (p.PointAtStart.X, p.PointAtStart.Y, p.PointAtStart.Z),
    (p.PointAtEnd.X, p.PointAtEnd.Y, p.PointAtEnd.Z),
) for p in c10_pieces]
check(done and len(c10_pieces) == 6
      and all(abs(c - 10.0) < 1e-9 for c in c10_chords),
      f"Divide Split EqualChordLength 10 on closed r=10 circle produces 6 exact pieces of chord 10 "
      f"({c10_chords}, {msg!r})")

ctx, msg, done = divide_run(["MarkEnds=Yes", "Split=Yes", "2"])
ends = sorted((g.Location.X, g.Location.Y, g.Location.Z)
              for g, base, _l, _d in ctx.added if base == "Divide")
check(done and ends == [(0.0, 0.0, 0.0), (10.0, 0.0, 0.0)],
      f"Divide MarkEnds on an open line: points exactly at both ends ({ends})")
ctx, msg, done = divide_run(["MarkEnds=Yes", "Split=Yes", "3"], bridge.make_circle((0, 0, 0), 2.0))
check(done and sum(1 for _g, b, _l, _d in ctx.added if b == "Divide") == 1,
      "Divide MarkEnds on a closed curve: one point, its ends coincide")
ctx, msg, done = divide_run(["MarkEnds=Yes", "4"])
check(done and sum(1 for _g, b, _l, _d in ctx.added if b == "Divide") == 5,
      "Divide MarkEnds with point output adds nothing where a division point already is")

ctx, msg, done = divide_run(["GroupOutput=Yes", "MarkEnds=Yes", "Split=Yes", "3"])
groups = {tuple(f.Attributes.GetGroupList2() or []) for f in ctx.model.file.Objects}
check(done and len(ctx.model.file.Groups) == 1 and groups == {(0,)}
      and len(ctx.model.file.Objects) == 5 and "grouped 5 object(s)" in msg,
      f"Divide GroupOutput: the 3 pieces and 2 end points are in one new group ({msg!r})")
ctx, msg, done = divide_run(["4"])
check(len(ctx.model.file.Groups) == 0, "Divide without GroupOutput makes no group")


# ===========================================================================
print()
print("Rotate: the transform helper is patched; args[1:] feed it correctly")
# ===========================================================================
captured = {}


def _recording_transform(ctx, xform):
    captured["xform"] = xform
    return [o.name for o in ctx.selected_objects()]


_orig = commands._apply_transform_to_selection
commands._apply_transform_to_selection = _recording_transform
try:
    cmd = fresh("rotate")
    ctx = FakeCtx()
    ctx.add_input(a_line(), "L1")
    cmd.begin(ctx)                                   # object step prefilled
    cmd.feed("0,0,0", ctx)                           # center
    # the reference Rotate has NO axis prompt ("Pick the center of rotation. Type the
    # angle, or pick two reference points" -- the axis is the CPlane normal), so the
    # angle finishes it. The old typed x/y/z step is gone.
    msg, done = cmd.feed("90", ctx)                  # angle
    check(done is True and "Rotated" in (msg or ""),
          f"Rotate: center/angle read from args[1:] ({msg!r})")
    check("xform" in captured, "Rotate: reached the transform helper (no arg crash)")
finally:
    commands._apply_transform_to_selection = _orig


# ===========================================================================
print()
print("Scale: flow (made it headless; spike/test_transform_cmds.py runs it for real)")
# ===========================================================================
cmd = fresh("scale")
ctx = FakeCtx()
ctx.add_input(a_line(), "L1")
cmd.begin(ctx)
check(cmd.args and cmd.args[0] == ["L1"] and cmd.step_index == 1,
      f"Scale: object step consumed, now at the next step ({cmd.args[:1]}, i={cmd.step_index})")
# the reference Scale picks a BASE POINT next ("Pick a base point, or press Enter to use
# the center of the bounding box") -- the factor follows it.
check(cmd.steps[cmd.step_index][1] == commands.POINT
      and cmd.steps[cmd.step_index][0].startswith("Base point"),
      "Scale: the next step is the base point")


print()
print("=" * 60)
if failures:
    print(f"{len(failures)} of {checks} CHECKS FAILED:")
    for f in failures:
        print(f"  - {f}")
    sys.exit(1)
print(f"TESTS PASSED ({checks} checks)")
