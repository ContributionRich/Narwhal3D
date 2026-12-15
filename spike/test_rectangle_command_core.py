"""Independent tests for native `Rectangle` command_core execution (#320).

Exercises `narwhal3d.native_command.Session(COMMAND_RECTANGLE, ...)` directly
against the compiled application-core library on every platform (no bpy
required), verifies named refusal with no Python fallback when the library is
absent, and when `rhino3dm` is available verifies full `RectangleCmd` host
execution, exact curve properties (closed polyline and rational degree-2 NURBS
corner arcs for Rounded), Undo/Redo, and save/reload round-trip. Section 4 covers
`Plane` (#713), the same session as one exact planar face (CREATE_PLANAR_SURFACE).
"""
from __future__ import annotations

import importlib.util
import math
import os
import subprocess
import sys
import types
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
if "narwhal3d" not in sys.modules:
    pkg = types.ModuleType("narwhal3d")
    pkg.__path__ = [str(ROOT / "narwhal3d")]
    sys.modules["narwhal3d"] = pkg


def _load(name: str, rel: str):
    if name in sys.modules:
        return sys.modules[name]
    spec = importlib.util.spec_from_file_location(name, ROOT / rel)
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


cplane = _load("narwhal3d.cplane", "narwhal3d/cplane.py")
native_document_session = _load("narwhal3d.native_document_session", "narwhal3d/native_document_session.py")
native_command = _load("narwhal3d.native_command", "narwhal3d/native_command.py")

checks = 0
failures: list[str] = []


def check(cond: bool, label: str) -> None:
    global checks
    checks += 1
    print(f"  {'ok  ' if cond else 'FAIL'} {label}")
    if not cond:
        failures.append(label)


def near3(a, b, tol=1e-9) -> bool:
    return math.dist(a, b) <= tol


def _run_session(lines, plane=None, rev=10):
    plane = plane or cplane.WORLD_TOP
    s = native_command.Session(native_command.COMMAND_RECTANGLE, rev, plane, "Millimeters")
    reply = s.first
    try:
        for line in lines:
            if isinstance(line, tuple):
                kind, payload = line
                if kind == native_command.INPUT_POINT:
                    reply = s.feed(kind, "", rev, plane, "Millimeters", point=payload)
                else:
                    reply = s.feed(kind, "", rev, plane, "Millimeters")
            else:
                reply = s.feed(native_command.INPUT_TEXT, line, rev, plane, "Millimeters")
            if reply.transition != native_command.PROMPT:
                break
        pts = s.effect_points(reply) if reply.transition == native_command.EFFECT else None
        done = None
        if reply.transition == native_command.EFFECT:
            done = s.resolve(reply, native_command.APPLIED, rev + 1, "Rectangle 1")
        return reply, pts, done
    finally:
        s.close()


print("-- 1. Native Rectangle session transitions, CPlane, variants, refusals --")

# Default opposite corners + elevation (#151)
eff, pts, done = _run_session(["w0,0,3", "w4,2,0"])
check(eff.transition == native_command.EFFECT and eff.effect_kind == native_command.EFFECT_CREATE_RECTANGLE,
      "default corners emit EFFECT_CREATE_RECTANGLE")
check(pts is not None and len(pts) == 4 and near3(pts[0], (0, 0, 3)) and near3(pts[2], (4, 2, 3)),
      f"first corner elevation z=3 preserved ({pts})")
check(done is not None and done.message == "Created Rectangle 1",
      f"APPLIED message matches Python ({done and done.message!r})")

# Non-world Front CPlane: local (1,2) -> (5,7) lies in world y=0, x in [1,5], z in [2,7]
eff, pts, _ = _run_session(["1,2", "5,7"], plane=cplane.WORLD_FRONT)
check(pts is not None and len(pts) == 4
      and near3(pts[0], (1, 0, 2)) and near3(pts[1], (5, 0, 2))
      and near3(pts[2], (5, 0, 7)) and near3(pts[3], (1, 0, 7)),
      f"Front CPlane transforms local corners into world XZ ({pts})")

# Typed length + Enter square (and '3' is length 3, not 3Point)
eff, pts, _ = _run_session(["1,2,0", "3", (native_command.INPUT_ENTER, None)])
check(pts is not None and len(pts) == 4 and near3(pts[0], (1, 2, 0)) and near3(pts[2], (4, 5, 0)),
      f"typed length 3 + Enter builds 3x3 square ({pts})")

# Center mode at elevation z=2
eff, pts, _ = _run_session(["Center", "w5,3,2", "w10,6,0"])
check(pts is not None and len(pts) == 4 and near3(pts[0], (0, 0, 2)) and near3(pts[2], (10, 6, 2)),
      f"Center mode builds axis-aligned [0..10]x[0..6] at z=2 ({pts})")

# 3Point rotated 3-4-5 edge
eff, pts, _ = _run_session(["3Point", "0,0,0", "3,4,0", "-4,3,0"])
check(pts is not None and len(pts) == 4
      and near3(pts[0], (0, 0, 0)) and near3(pts[1], (3, 4, 0))
      and near3(pts[2], (-1, 7, 0)) and near3(pts[3], (-4, 3, 0)),
      f"3Point builds rotated 5x5 rectangle ({pts})")

# Vertical mode + Enter uses edge width
eff, pts, _ = _run_session(["Vertical", "0,0,0", "4,0,0", (native_command.INPUT_ENTER, None), "2,0,-1"])
check(pts is not None and len(pts) == 4
      and near3(pts[0], (0, 0, 0)) and near3(pts[1], (4, 0, 0))
      and near3(pts[2], (4, 0, -4)) and near3(pts[3], (0, 0, -4)),
      f"Vertical mode builds 4x4 rectangle below CPlane ({pts})")

# Rounded pass-through point on R2 arc
pt = 2.0 - math.sqrt(2.0)
eff, pts, done = _run_session(["Rounded", "0,0,0", "10,6,0", (native_command.INPUT_POINT, (pt, pt, 0.0))])
check(pts is not None and len(pts) == 5 and abs(pts[4][0] - 2.0) < 1e-12,
      f"Rounded pass-through point solves to exact R=2 ({pts and pts[4]})")
check(done is not None and done.message == "Created Rectangle 1 (corners R2)",
      f"Rounded APPLIED message formats corner radius ({done and done.message!r})")

# Rounded with radius == 0 emits plain 4-point sharp rectangle
eff, pts, done = _run_session(["Rounded", "0,0,0", "10,6,0", "0"])
check(pts is not None and len(pts) == 4 and done is not None and done.message == "Created Rectangle 1",
      f"Rounded r=0 emits plain 4-corner rectangle ({pts and len(pts)}, {done and done.message!r})")

# Vertical with elevated edge end b=(4,0,3) projects b into CPlane so height == 5.0
eff, pts, _ = _run_session(["Vertical", "0,0,0", "w4,0,3", "5", "w2,0,1"])
check(pts is not None and len(pts) == 4
      and near3(pts[0], (0, 0, 0)) and near3(pts[1], (4, 0, 0))
      and near3(pts[2], (4, 0, 5)) and near3(pts[3], (0, 0, 5)),
      f"Vertical projects elevated edge end into CPlane with exact height 5 ({pts})")

# Native session state query drives preview/mode/step/ortho without Python re-parsing
s = native_command.Session(native_command.COMMAND_RECTANGLE, 1, cplane.WORLD_TOP, "Millimeters")
try:
    st0 = s.rectangle_state()
    s.feed(native_command.INPUT_TEXT, "1,2,3", 1, cplane.WORLD_TOP, "Millimeters")
    st1 = s.rectangle_state()
    s.feed(native_command.INPUT_TEXT, "10", 1, cplane.WORLD_TOP, "Millimeters")
    st2 = s.rectangle_state()
finally:
    s.close()
check(st0.mode == native_command.RECT_MODE_DEFAULT
      and st0.step == native_command.RECT_STEP_FIRST_CORNER
      and bool(st0.flags & native_command.RECT_FLAG_PERMITS_ORTHO)
      and st0.points == [],
      f"initial rectangle_state reports default/first-corner ({st0})")
check(st1.step == native_command.RECT_STEP_OTHER_OR_LENGTH
      and not (st1.flags & native_command.RECT_FLAG_PERMITS_ORTHO)
      and bool(st1.flags & native_command.RECT_FLAG_STEP_DISTANCE)
      and len(st1.points) == 1 and near3(st1.points[0], (1, 2, 3)),
      f"after first corner rectangle_state reports accepted point and DISTANCE ({st1})")
check(st2.step == native_command.RECT_STEP_WIDTH
      and bool(st2.flags & native_command.RECT_FLAG_HAS_TYPED_LENGTH)
      and abs(st2.scalar - 10.0) < 1e-12,
      f"after typed length rectangle_state reports WIDTH and scalar=10 ({st2})")

# EdgeMidpoint (#556) and AroundCurve (#564) are native modes chosen before the first
# point; after it they are refused by name. Then zero-area, oversized radius, Cancel.
s = native_command.Session(native_command.COMMAND_RECTANGLE, 1, cplane.WORLD_TOP, "Millimeters")
try:
    r_em = s.feed(native_command.INPUT_TEXT, "EdgeMidpoint", 1, cplane.WORLD_TOP, "Millimeters")
    st_em = s.rectangle_state()
    r_ac = s.feed(native_command.INPUT_TEXT, "AroundCurve", 1, cplane.WORLD_TOP, "Millimeters")
    st_ac = s.rectangle_state()
    r_esc = s.feed(native_command.INPUT_CANCEL, "", 1, cplane.WORLD_TOP, "Millimeters")
finally:
    s.close()
check(r_em.transition == native_command.PROMPT and "EdgeMidpoint mode" in (r_em.message or "")
      and st_em.mode == native_command.RECT_MODE_EDGE_MIDPOINT
      and st_em.steps == (native_command.RECT_STEP_EDGE_MIDPOINT, native_command.RECT_STEP_EDGE_END,
                          native_command.RECT_STEP_EDGE_OPPOSITE),
      f"EdgeMidpoint enters its native mode ({r_em.message!r}, {st_em})")
check(r_ac.transition == native_command.PROMPT and "AroundCurve mode" in (r_ac.message or "")
      and st_ac.mode == native_command.RECT_MODE_AROUND_CURVE
      and bool(st_ac.flags & native_command.RECT_FLAG_STEP_OBJECTS),
      f"AroundCurve enters its native mode ({r_ac.message!r}, {st_ac})")
s = native_command.Session(native_command.COMMAND_RECTANGLE, 1, cplane.WORLD_TOP, "Millimeters")
try:
    s.feed(native_command.INPUT_TEXT, "0,0,0", 1, cplane.WORLD_TOP, "Millimeters")
    late = [s.feed(native_command.INPUT_TEXT, opt, 1, cplane.WORLD_TOP, "Millimeters").message
            for opt in ("EdgeMidpoint", "AroundCurve")]
finally:
    s.close()
check(late == ["Rectangle: EdgeMidpoint is chosen before the first point",
               "Rectangle: AroundCurve is chosen before the first point"],
      f"EdgeMidpoint/AroundCurve after the first point refused by name ({late})")
check(r_esc.transition == native_command.CANCELLED and r_esc.message == "Rectangle cancelled",
      f"Escape cancels cleanly ({r_esc.message!r})")

eff, pts, _ = _run_session(["0,0,0", "10,0,0"])
check(eff.transition == native_command.CANCELLED and pts is None and "no area" in (eff.message or ""),
      f"zero-area corners refused with no effect ({eff.message!r})")

eff, pts, _ = _run_session(["Rounded", "0,0,0", "10,6,0", "4"])
check(eff.transition == native_command.CANCELLED and pts is None
      and "larger than half the shorter side" in (eff.message or ""),
      f"oversized rounded radius refused with no effect ({eff.message!r})")

print("\n-- 2. Missing native library refuses by name with no Python fallback --")
env = dict(os.environ)
env["NARWHAL_APPLICATION_CORE"] = str(ROOT / "nonexistent_application_core_for_test.dll")
probe = subprocess.run(
    [sys.executable, "-c",
     "import importlib.util, pathlib, sys, types; "
     "root = pathlib.Path(sys.argv[1]); "
     "pkg = types.ModuleType('narwhal3d'); pkg.__path__ = [str(root / 'narwhal3d')]; sys.modules['narwhal3d'] = pkg; "
     "load = lambda n, r: (lambda s: (lambda m: (sys.modules.__setitem__(n, m), s.loader.exec_module(m), m)[2])(importlib.util.module_from_spec(s)))(importlib.util.spec_from_file_location(n, root / r)); "
     "load('narwhal3d.native_document_session', 'narwhal3d/native_document_session.py'); "
     "m2 = load('narwhal3d.native_command', 'narwhal3d/native_command.py'); "
     "m3 = load('narwhal3d.cplane', 'narwhal3d/cplane.py'); "
     "m2.Session(m2.COMMAND_RECTANGLE, 0, m3.WORLD_TOP, 'Millimeters')",
     str(ROOT)],
    env=env,
    capture_output=True,
    text=True,
)
check(probe.returncode != 0 and "SessionUnavailable" in probe.stderr
      and "no Python fallback" in probe.stderr,
      "missing library raises named SessionUnavailable with no Python fallback")

print("\n-- 3. Host RectangleCmd exact curve, Undo/Redo, and save/reload (when rhino3dm available) --")
try:
    import rhino3dm as r3
except ImportError:
    print("  skip rhino3dm not installed in this Python interpreter")
else:
    import tempfile
    bridge = _load("narwhal3d.bridge", "narwhal3d/bridge.py")
    model = _load("narwhal3d.model", "narwhal3d/model.py")
    _load("narwhal3d.options", "narwhal3d/options.py")
    commands = _load("narwhal3d.commands", "narwhal3d/commands.py")

    ctx = commands.NarwhalContext(model.NarwhalModel())
    # Preview cancel leaves document unchanged
    cmd = commands.RectangleCmd()
    cmd.begin(ctx)
    cmd.feed("0,0,0", ctx)
    msg, done = cmd.feed("", ctx)
    check(done and msg == "Rectangle cancelled" and len(ctx.model.file.Objects) == 0,
          "cancelled Rectangle leaves document unchanged")
    # COMMANDS keeps one instance per command: a second invocation must get a fresh session.
    cmd.begin(ctx)
    cmd.feed("0,0,0", ctx)
    msg, done = cmd.feed("", ctx)
    check(done and msg == "Rectangle cancelled", "reused RectangleCmd instance starts a fresh session")

    # Rounded Rectangle on Front CPlane: 1 Undo record, exact rational arcs, save/reload exact
    ctx.active_cplane = lambda: cplane.WORLD_FRONT
    cmd = commands.RectangleCmd()
    cmd.begin(ctx)
    applied = []
    _resolve = native_command.Session.resolve

    def _recording_resolve(self, reply, outcome, revision, text):
        if outcome == native_command.APPLIED:
            applied.append((reply.effect_revision, revision,
                            int(ctx.model.object_registry_revision()["revision"])))
        return _resolve(self, reply, outcome, revision, text)

    native_command.Session.resolve = _recording_resolve
    try:
        for line in ("Rounded", "0,0,0", "10,6,0", "2"):
            msg, done = cmd.feed(line, ctx)
    finally:
        native_command.Session.resolve = _resolve
    # APPLIED must carry the revision observed AFTER the Python-side publication
    # (`_published_revision`, as in #607/#608), never the pre-publication one.
    ctx.model.snapshot()
    observed = int(ctx.model.object_registry_revision()["revision"])
    check(len(applied) == 1 and applied[0][1] == applied[0][2] == observed
          and applied[0][1] > applied[0][0],
          f"APPLIED reports the published registry revision {applied} (observed {observed})")
    check(done and "corners R2" in (msg or "") and len(ctx.model.file.Objects) == 1,
          f"host RectangleCmd Rounded created 1 object ({msg!r})")
    check(len(ctx.undo._undo) == 1, f"created exactly 1 Undo record ({len(ctx.undo._undo)})")
    geom = ctx.model.file.Objects[0].Geometry
    check(geom.IsClosed and isinstance(geom, r3.PolyCurve), "Rounded rectangle is closed PolyCurve")
    arcs = [geom.SegmentCurve(i) for i in range(geom.SegmentCount)
            if geom.SegmentCurve(i).TryGetArc() is not None and not geom.SegmentCurve(i).IsLinear()]
    check(len(arcs) == 4 and all(a.IsRational and a.Degree == 2 for a in arcs),
          "Rounded rectangle corners are 4 exact rational degree-2 NURBS arcs")

    with tempfile.NamedTemporaryFile(suffix=".3dm", delete=False) as tmp:
        tmp_path = tmp.name
    try:
        ctx.model.save(tmp_path)
        reloaded = model.NarwhalModel.load(tmp_path)
        rgeom = reloaded.file.Objects[0].Geometry
        check(rgeom.IsClosed and isinstance(rgeom, r3.PolyCurve),
              "reloaded Rounded rectangle stays closed PolyCurve")
    finally:
        os.unlink(tmp_path)

    # The host Undo contract is `NarwhalContext.undo_last()`: it restores the record's
    # "before" snapshot. `ctx.undo.undo(...)` only moves the history cursor and restores
    # nothing without a `restore` callback, which made this assertion fail (review r8).
    check(ctx.undo_last() == "Rectangle" and len(ctx.model.file.Objects) == 0,
          "Undo removes Rectangle cleanly")
    check(ctx.redo_last() == "Rectangle" and len(ctx.model.file.Objects) == 1,
          "Redo restores Rectangle cleanly")
    rgeom = ctx.model.file.Objects[0].Geometry
    check(isinstance(rgeom, r3.PolyCurve) and rgeom.IsClosed,
          "Redo restores the exact closed PolyCurve")

print("\n-- 4. Plane (#713): the Rectangle corner machine -> one exact planar surface --")
s = native_command.Session(native_command.COMMAND_PLANE, 3, cplane.WORLD_TOP, "Millimeters")
try:
    first = s.first
    r1 = s.feed(native_command.INPUT_TEXT, "Center", 3, cplane.WORLD_TOP, "Millimeters")
    r2 = s.feed(native_command.INPUT_TEXT, "1,2,0", 3, cplane.WORLD_TOP, "Millimeters")
    r3_ = s.feed(native_command.INPUT_TEXT, "3Point", 3, cplane.WORLD_TOP, "Millimeters")
    eff = s.feed(native_command.INPUT_TEXT, "5,4,0", 3, cplane.WORLD_TOP, "Millimeters")
    pts = s.effect_points(eff)
    done = s.resolve(eff, native_command.APPLIED, 4, "Plane 1")
finally:
    s.close()
check(first.prompt.startswith("First corner of plane (") and "Rounded" not in first.prompt,
      f"Plane prompts with Plane's option list ({first.prompt!r})")
check(r1.message == "Plane: the Center option is not implemented yet"
      and r3_.message == "Plane: 3Point is chosen before the first point",
      f"Plane refuses Center and a late 3Point by name ({r1.message!r}, {r3_.message!r})")
check(eff.effect_kind == native_command.EFFECT_CREATE_PLANAR_SURFACE and len(pts) == 4
      and near3(pts[0], (1, 2, 0)) and near3(pts[2], (5, 4, 0)),
      f"Plane emits CREATE_PLANAR_SURFACE with the four corners ({eff.effect_kind}, {pts})")
check(done.message == "Created Plane 1 (planar surface, area 8)",
      f"Plane APPLIED reports the exact area ({done.message!r})")

try:
    import rhino3dm as r3
except ImportError:
    print("  skip rhino3dm not installed in this Python interpreter")
else:
    import tempfile
    kernel = _load("narwhal3d.kernel", "narwhal3d/kernel/__init__.py") \
        if "narwhal3d.kernel" not in sys.modules else sys.modules["narwhal3d.kernel"]
    ctx = commands.NarwhalContext(model.NarwhalModel())
    tilt = cplane.CPlane((1.0, 2.0, 3.0), (0.6, 0.8, 0.0), (-0.48, 0.36, 0.8))
    ctx.active_cplane = lambda: tilt
    cmd = commands.PlaneCmd()
    cmd.begin(ctx)
    for line in ("0,0,0", "4", "2.5"):
        msg, done = cmd.feed(line, ctx)
    check(done and msg == f"Created {ctx.model.file.Objects[0].Attributes.Name} (planar surface, area 10)"
          and len(ctx.model.file.Objects) == 1
          and ctx.model.file.Objects[0].Attributes.Name.startswith("Plane"),
          f"host PlaneCmd created one planar surface named Plane ({msg!r})")
    check(len(ctx.undo._undo) == 1 and ctx.undo.undo_name == "Plane",
          f"exactly one Undo record named Plane ({len(ctx.undo._undo)})")
    geom = ctx.model.file.Objects[0].Geometry
    recipe = kernel.recipe_of(geom)
    check(isinstance(geom, r3.Brep) and kernel.face_summary(geom) == (1, 1)
          and not kernel.looks_tessellated(geom) and kernel.honesty_problem(geom) is None,
          f"Plane is ONE exact PLANE face ({kernel.face_summary(geom)})")
    check(isinstance(recipe, dict) and recipe.get("kind") == "planar_face",
          f"Plane keeps its planar_face recipe ({recipe and recipe.get('kind')})")
    face = geom.Faces[0]
    n = face.NormalAt(0.5 * (face.Domain(0).T0 + face.Domain(0).T1),
                      0.5 * (face.Domain(1).T0 + face.Domain(1).T1))
    check(abs(abs(n.X * 0.64 + n.Y * -0.48 + n.Z * 0.6) - 1.0) < 1e-9,
          "the face lies in the active CPlane (normal = CPlane z)")
    with tempfile.NamedTemporaryFile(suffix=".3dm", delete=False) as tmp:
        tmp_path = tmp.name
    try:
        ctx.model.save(tmp_path)
        reloaded = model.NarwhalModel.load(tmp_path)
        rgeom = reloaded.file.Objects[0].Geometry
        rrec = kernel.recipe_of(rgeom)
        check(kernel.face_summary(rgeom) == (1, 1) and isinstance(rrec, dict)
              and rrec.get("kind") == "planar_face",
              "reloaded Plane is still one PLANE face with its recipe")
    finally:
        os.unlink(tmp_path)
    check(ctx.undo_last() == "Plane" and len(ctx.model.file.Objects) == 0, "Undo removes Plane")
    check(ctx.redo_last() == "Plane" and len(ctx.model.file.Objects) == 1, "Redo restores Plane")

    # A failed acknowledgement after insertion rolls the document back and leaves no record.
    before = len(ctx.undo._undo)
    _resolve = native_command.Session.resolve

    def _failing_resolve(self, reply, outcome, revision, text):
        raise native_command.CommandError("injected acknowledgement failure")

    cmd = commands.PlaneCmd()
    cmd.begin(ctx)
    cmd.feed("10,10,0", ctx)
    native_command.Session.resolve = _failing_resolve
    try:
        raised = False
        try:
            cmd.feed("12,13,0", ctx)
        except native_command.CommandError:
            raised = True
    finally:
        native_command.Session.resolve = _resolve
    check(raised and len(ctx.model.file.Objects) == 1 and len(ctx.undo._undo) == before,
          "a failed Plane acknowledgement unwinds the insertion and its Undo record")

print(f"\n{checks - len(failures)}/{checks} passed")
if failures:
    sys.exit(1)
