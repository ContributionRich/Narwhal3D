"""Test suite for Picture AroundCurve option (#71).

Exercises the AroundCurve mode of PictureCmd:
- FLOWS, prompts, and mode-selection guards
- Rust pure_core perpendicular curve-frame calculation and deterministic up-vector stabilization
- Exact planar Brep face, perpendicularity to curve tangent, aspect ratio, and image metadata
- Typed width, 3D corner pick (projected into perpendicular plane), and live_frame parity
- Single Undo step boundary (and no undo step on refusal)
- Explicit refusals (missing object, non-curve object, degenerate tangent, ambiguous circle
  center, zero/negative size, corner on tangent line, mode after first corner)
"""
import importlib.util
import math
import os
import struct
import sys
import tempfile
import types
import zlib

import rhino3dm as r3

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
pkg = types.ModuleType("narwhal3d")
pkg.__path__ = [os.path.join(ROOT, "narwhal3d")]
sys.modules["narwhal3d"] = pkg


def _load(name, rel):
    spec = importlib.util.spec_from_file_location(name, os.path.join(ROOT, rel))
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


cplane = _load("narwhal3d.cplane", "narwhal3d/cplane.py")
bridge = _load("narwhal3d.bridge", "narwhal3d/bridge.py")
analysis = _load("narwhal3d.analysis", "narwhal3d/analysis.py")
undo = _load("narwhal3d.undo", "narwhal3d/undo.py")
model = _load("narwhal3d.model", "narwhal3d/model.py")
_load("narwhal3d.options", "narwhal3d/options.py")
filedialog = _load("narwhal3d.filedialog", "narwhal3d/filedialog.py")
commands = _load("narwhal3d.commands", "narwhal3d/commands.py")
picture = _load("narwhal3d.picture", "narwhal3d/picture.py")


class NamedRef:
    def __init__(self, name):
        self.name = name


class Ctx:
    """Headless NarwhalContext slice with NarwhalModel, selection, and UndoStack."""

    def __init__(self, plane=None):
        self.model = model.NarwhalModel()
        self.plane = plane or cplane.WORLD_TOP
        self.undo = undo.UndoStack()
        self.n = 0
        self.ids = {}
        self._selected = []

    def begin_undo(self, name):
        return self.undo.begin(name)

    def end_undo(self):
        return self.undo.end()

    def note_change(self, name=None):
        if not self.undo.enabled:
            return False
        if self.undo.recording and self.undo.captured:
            return False
        implicit = not self.undo.recording
        if implicit:
            self.undo.begin(name or "Change")
        captured = self.undo.capture(self.model.snapshot())
        if implicit:
            self.undo.end()
        return captured

    def undo_last(self):
        if not self.undo.can_undo:
            return None
        name = self.undo.undo_name
        record = self.undo.undo(self.model.snapshot())
        self.model.restore(record.before)
        return name

    def redo_last(self):
        if not self.undo.can_redo:
            return None
        name = self.undo.redo_name
        record = self.undo.redo(self.model.snapshot())
        self.model.restore(record.after)
        return name

    def active_cplane(self):
        return self.plane

    def selected_objects(self):
        return [NamedRef(n) for n in self._selected]

    def select_by_names(self, names):
        self._selected = list(names)

    def add_geometry(self, geom, base_name, layer_index=None):
        self.note_change(base_name)
        self.n += 1
        nm = f"{base_name}_{self.n}"
        obj_id, _ = self.model.add_object(geom, nm, 0 if layer_index is None else layer_index)
        if bridge.picture_frame(geom) is not None:
            commands._assign_picture_material(self.model, obj_id, geom)
        self.ids[nm] = obj_id
        return obj_id, nm

    def geom_by_name(self, name):
        for o in self.model.file.Objects:
            if o.Attributes.Name == name:
                return o.Geometry
        return None


def make_dummy_png(w=400, h=200):
    f = tempfile.NamedTemporaryFile(suffix=".png", delete=False)
    sig = b"\x89PNG\r\n\x1a\n"
    ihdr_data = struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)
    ihdr = (struct.pack(">I", len(ihdr_data)) + b"IHDR" + ihdr_data
            + struct.pack(">I", zlib.crc32(b"IHDR" + ihdr_data)))
    raw = b"\x00" * (1 + w * 3) * h
    comp = zlib.compress(raw)
    idat = (struct.pack(">I", len(comp)) + b"IDAT" + comp
            + struct.pack(">I", zlib.crc32(b"IDAT" + comp)))
    iend = struct.pack(">I", 0) + b"IEND" + struct.pack(">I", zlib.crc32(b"IEND"))
    f.write(sig + ihdr + idat + iend)
    f.close()
    return f.name


PNG_PATH = make_dummy_png(400, 200)  # aspect 2.0

checks = 0
failures = []


def check(cond, msg):
    global checks
    checks += 1
    if not cond:
        failures.append(msg)
        print(f"  FAIL {msg}")
    else:
        print(f"  ok   {msg}")


def dot(a, b):
    return a[0] * b[0] + a[1] * b[1] + a[2] * b[2]


def norm(a):
    return math.sqrt(dot(a, a))


def sub(a, b):
    return (a[0] - b[0], a[1] - b[1], a[2] - b[2])


def run_around_curve(ctx, lines):
    filedialog.ask_open_path = lambda title, start, filters=None: (filedialog.OK, PNG_PATH)
    cmd = commands.PictureCmd()
    msg, done = cmd.begin(ctx)
    for line in lines:
        if done:
            break
        msg, done = cmd.feed(line, ctx)
    pictures = [o.Geometry for o in ctx.model.file.Objects
                if bridge.picture_frame(o.Geometry) is not None]
    return cmd, pictures, msg, done


try:
    print("-- Picture AroundCurve FLOW and Mode selection --")
    ctx_mode = Ctx()
    filedialog.ask_open_path = lambda title, start, filters=None: (filedialog.OK, PNG_PATH)
    cmd = commands.PictureCmd()
    msg, done = cmd.begin(ctx_mode)
    check(not done and cmd.step_index == 1, "begin advances to step 1")

    res, done = cmd.on_mode("AroundCurve", ctx_mode)
    check(cmd._flow == "AroundCurve" and not done, "on_mode sets AroundCurve flow")
    check(len(cmd.steps) == 4, "steps count is 4 (file, curve, center, corner/length)")
    check(cmd.steps[1] == ("Select curve:", commands.OBJECTS), "step 1 asks for curve")
    check(cmd.steps[2] == ("Center of picture:", commands.POINT), "step 2 asks for center")
    check(cmd.steps[3] == ("Corner or length:", commands.DISTANCE), "step 3 asks for corner/length")

    print("\n-- Line curve + typed width (X-axis, exactness, aspect, metadata, Undo) --")
    ctx1 = Ctx()
    ctx1.add_geometry(bridge.make_line((0, 0, 0), (10, 0, 0)), "Rail")
    ctx1.undo.clear()
    cmd1, pics1, msg1, done1 = run_around_curve(
        ctx1, ["AroundCurve", "Rail_1", "5,0,0", "6"]
    )
    check(done1 and len(pics1) == 1, f"line + typed width creates 1 picture ({msg1!r})")
    g1 = pics1[0]
    check(isinstance(g1, r3.Brep) and len(g1.Faces) == 1 and g1.Faces[0].IsPlanar(),
          "result is a single exact planar Brep face")
    f1 = bridge.picture_frame(g1)
    check(f1 is not None and f1["image"] == PNG_PATH, "frame preserves image path")
    # OURS (#71): tangent=(1,0,0), up_hint=(0,0,1) -> u along +Y (width 6), v along +Z (height 3)
    check(f1["origin"] == [5.0, -3.0, -1.5]
          and f1["u"] == [0.0, 6.0, 0.0]
          and f1["v"] == [0.0, 0.0, 3.0],
          f"frame matches perpendicular basis & aspect ({f1})")
    corners1 = picture.corners(f1)
    check(all(abs(dot(sub(c, (5.0, 0.0, 0.0)), (1.0, 0.0, 0.0))) < 1e-12 for c in corners1),
          "all 4 corners lie strictly in plane perpendicular to curve tangent")
    check(abs(norm(f1["u"]) / norm(f1["v"]) - 2.0) < 1e-12, "aspect ratio 2:1 preserved")
    check(picture.uv_of(f1, (5.0, 0.0, 0.0)) == (0.5, 0.5), "curve point is at picture center UV (0.5, 0.5)")
    mat1 = ctx1.model.object_material(ctx1.ids.get("Picture_2"))
    tex1 = mat1.GetBitmapTexture() if mat1 is not None else None
    check(mat1 is not None and mat1.Name == os.path.basename(PNG_PATH)
          and tex1 is not None and tex1.FileName == PNG_PATH,
          "Picture material and texture preserved")
    # Single Undo step
    check(ctx1.undo.can_undo and ctx1.undo.undo_name == "Picture",
          f"exactly one Picture undo step recorded ({ctx1.undo.undo_name!r})")
    ctx1.undo_last()
    pics_after_undo = [o.Geometry for o in ctx1.model.file.Objects
                       if bridge.picture_frame(o.Geometry) is not None]
    check(len(pics_after_undo) == 0 and ctx1.geom_by_name("Rail_1") is not None,
          "single Undo removes Picture and keeps Rail_1")
    ctx1.redo_last()
    pics_after_redo = [o.Geometry for o in ctx1.model.file.Objects
                       if bridge.picture_frame(o.Geometry) is not None]
    check(len(pics_after_redo) == 1 and bridge.picture_frame(pics_after_redo[0]) == f1,
          "Redo restores Picture with identical frame")

    print("\n-- Vertical line (tangent collinear with CPlane Z) deterministic stabilization --")
    ctx_v = Ctx()
    ctx_v.add_geometry(bridge.make_line((1, 2, 0), (1, 2, 10)), "Vert")
    _cv, pics_v, msg_v, done_v = run_around_curve(
        ctx_v, ["AroundCurve", "Vert_1", "1,2,3", "4"]
    )
    check(done_v and len(pics_v) == 1, f"vertical curve succeeds ({msg_v!r})")
    fv = bridge.picture_frame(pics_v[0])
    check(fv["origin"] == [-1.0, 1.0, 3.0]
          and fv["u"] == [4.0, 0.0, 0.0]
          and fv["v"] == [0.0, 2.0, 0.0],
          f"vertical curve stabilizes cleanly to XY plane ({fv})")

    print("\n-- Curved arc/circle + off-curve pick + 3D corner pick + live_frame + selection --")
    ctx_c = Ctx()
    arc = r3.Arc(r3.Point3d(10, 0, 0), r3.Point3d(0, 10, 0), r3.Point3d(-10, 0, 0)).ToNurbsCurve()
    ctx_c.add_geometry(arc, "ArcCurve")
    ctx_c.select_by_names(["ArcCurve_1"])
    filedialog.ask_open_path = lambda title, start, filters=None: (filedialog.OK, PNG_PATH)
    cmd_c = commands.PictureCmd()
    cmd_c.begin(ctx_c)
    cmd_c.feed("AroundCurve", ctx_c)
    cmd_c.feed("", ctx_c)               # Enter consumes selected ArcCurve_1
    cmd_c.feed("12,0,0", ctx_c)         # off-curve pick snaps to (10,0,0), tangent (0,1,0)
    preview = cmd_c.live_frame((7.0, 99.0, 1.0), ctx_c)
    check(preview is not None and preview[0] == PNG_PATH, "live_frame available at corner step")
    msg_c, done_c = cmd_c.feed("7,99,1", ctx_c)
    pics_c = [o.Geometry for o in ctx_c.model.file.Objects
              if bridge.picture_frame(o.Geometry) is not None]
    check(done_c and len(pics_c) == 1, f"arc + selection + corner pick succeeds ({msg_c!r})")
    fc = bridge.picture_frame(pics_c[0])
    # Tangent at (10,0,0) is (0,1,0); x_axis=(-1,0,0), y_axis=(0,0,1);
    # corner (7,99,1) -> du = -(7-10) = 3, dv = 1 -> 2*du=6, 2*dv=2 -> width=6, height=3
    check(abs(norm(fc["u"]) - 6.0) < 1e-9 and abs(norm(fc["v"]) - 3.0) < 1e-9,
          f"arc corner pick aspect-locked 6x3 ({fc})")
    check(all(abs(c[1]) < 1e-9 for c in picture.corners(fc)),
          "arc Picture lies strictly in Y=0 plane perpendicular to tangent (0,1,0)")
    check(preview is not None
          and all(abs(a - b) < 1e-9 for p1, p2 in zip(preview[1], (fc["origin"], fc["u"], fc["v"]))
                  for a, b in zip(p1, p2)),
          "live_frame matches final committed frame")

    print("\n-- Document tolerance and typed-width live_frame preview parity --")
    ctx_tol = Ctx()
    ctx_tol.model.file.Settings.ModelAbsoluteTolerance = 1e-6
    small_circ = r3.Circle(r3.Point3d(0, 0, 0), 0.001).ToNurbsCurve()
    ctx_tol.add_geometry(small_circ, "SmallCirc")
    cmd_tol, pics_tol, msg_tol, done_tol = run_around_curve(
        ctx_tol, ["AroundCurve", "SmallCirc_1", "0.001,0,0", "6"]
    )
    check(done_tol and len(pics_tol) == 1,
          f"small circle uses document tolerance 1e-6 rather than 0.01 ({msg_tol!r})")

    # Typed scalar width in input_buffer must preview width 6 (not 12 from cursor tuple)
    ctx_prev = Ctx()
    ctx_prev.add_geometry(bridge.make_line((0, 0, 0), (0, 0, 10)), "VertRail")
    filedialog.ask_open_path = lambda title, start, filters=None: (filedialog.OK, PNG_PATH)
    cmd_prev = commands.PictureCmd()
    cmd_prev.begin(ctx_prev)
    cmd_prev.feed("AroundCurve", ctx_prev)
    cmd_prev.feed("VertRail_1", ctx_prev)
    cmd_prev.feed("0,0,5", ctx_prev)
    had_state = "narwhal3d.state" in sys.modules
    saved_state = sys.modules.get("narwhal3d.state")
    fake_state = types.ModuleType("narwhal3d.state")
    fake_state.app_state = types.SimpleNamespace(input_buffer="6")
    sys.modules["narwhal3d.state"] = fake_state
    try:
        typed_prev = cmd_prev.live_frame((6.0, 0.0, 5.0), ctx_prev)
    finally:
        if had_state:
            sys.modules["narwhal3d.state"] = saved_state
        else:
            sys.modules.pop("narwhal3d.state", None)
    check(typed_prev is not None and abs(norm(typed_prev[1][1]) - 6.0) < 1e-9,
          f"live_frame previews typed scalar width 6 (got {typed_prev and typed_prev[1]})")

    print("\n-- Explicit refusal paths (no geometry, no undo step) --")
    # 1. Missing object
    ctx_r1 = Ctx()
    ctx_r1.undo.clear()
    _, p_r1, m_r1, d_r1 = run_around_curve(ctx_r1, ["AroundCurve", "DoesNotExist"])
    check(d_r1 and len(p_r1) == 0 and "no object named" in (m_r1 or "") and not ctx_r1.undo.can_undo,
          f"missing curve refused cleanly ({m_r1!r})")

    # 2. Non-curve object (Brep box)
    ctx_r2 = Ctx()
    box = r3.Brep.CreateFromBox(r3.Box(r3.BoundingBox(r3.Point3d(0, 0, 0), r3.Point3d(2, 2, 2))))
    ctx_r2.add_geometry(box, "SolidBox")
    ctx_r2.undo.clear()
    _, p_r2, m_r2, d_r2 = run_around_curve(ctx_r2, ["AroundCurve", "SolidBox_1"])
    check(d_r2 and len(p_r2) == 0 and "not a curve" in (m_r2 or "") and not ctx_r2.undo.can_undo,
          f"non-curve object refused cleanly ({m_r2!r})")

    # 3. Degenerate curve (zero-length / collapsed tangent)
    ctx_r3 = Ctx()
    deg = r3.NurbsCurve(3, False, 2, 2)
    deg.Points[0] = r3.Point4d(1, 1, 1, 1)
    deg.Points[1] = r3.Point4d(1, 1, 1, 1)
    deg.Knots[0], deg.Knots[1] = 0.0, 1.0
    ctx_r3.add_geometry(deg, "DegCrv")
    ctx_r3.undo.clear()
    _, p_r3, m_r3, d_r3 = run_around_curve(ctx_r3, ["AroundCurve", "DegCrv_1", "1,1,1", "4"])
    check(d_r3 and len(p_r3) == 0 and "degenerate" in (m_r3 or "") and not ctx_r3.undo.can_undo,
          f"degenerate curve tangent refused cleanly ({m_r3!r})")

    # 4. Ambiguous circle center pick
    ctx_r4 = Ctx()
    circ = r3.Circle(r3.Point3d(0, 0, 0), 5.0).ToNurbsCurve()
    ctx_r4.add_geometry(circ, "Circ")
    ctx_r4.undo.clear()
    _, p_r4, m_r4, d_r4 = run_around_curve(ctx_r4, ["AroundCurve", "Circ_1", "0,0,0", "4"])
    check(d_r4 and len(p_r4) == 0 and "unique point" in (m_r4 or "") and not ctx_r4.undo.can_undo,
          f"ambiguous circle center pick refused cleanly ({m_r4!r})")

    # 5. Zero and negative width
    for bad_w in ("0", "-3"):
        ctx_rw = Ctx()
        ctx_rw.add_geometry(bridge.make_line((0, 0, 0), (10, 0, 0)), "Rail")
        ctx_rw.undo.clear()
        _, p_rw, m_rw, d_rw = run_around_curve(ctx_rw, ["AroundCurve", "Rail_1", "5,0,0", bad_w])
        check(d_rw and len(p_rw) == 0 and "positive" in (m_rw or "") and not ctx_rw.undo.can_undo,
              f"invalid width {bad_w!r} refused cleanly ({m_rw!r})")

    # 6. Corner pick on tangent line (zero extent in perpendicular plane)
    ctx_rt = Ctx()
    ctx_rt.add_geometry(bridge.make_line((0, 0, 0), (10, 0, 0)), "Rail")
    ctx_rt.undo.clear()
    _, p_rt, m_rt, d_rt = run_around_curve(ctx_rt, ["AroundCurve", "Rail_1", "5,0,0", "8,0,0"])
    check(d_rt and len(p_rt) == 0 and "no size" in (m_rt or "") and not ctx_rt.undo.can_undo,
          f"corner on tangent line refused cleanly ({m_rt!r})")

    # 7. Choosing AroundCurve after first corner
    ctx_after = Ctx()
    filedialog.ask_open_path = lambda title, start, filters=None: (filedialog.OK, PNG_PATH)
    cmd_after = commands.PictureCmd()
    cmd_after.begin(ctx_after)
    cmd_after.feed("0,0,0", ctx_after)
    m_after, d_after = cmd_after.on_mode("AroundCurve", ctx_after)
    check(not d_after and "before the first corner" in (m_after or ""),
          f"AroundCurve after first corner refused ({m_after!r})")

finally:
    if os.path.exists(PNG_PATH):
        try:
            os.remove(PNG_PATH)
        except OSError:
            pass

print(f"\n{checks} checks, {len(failures)} failures.")
if failures:
    sys.exit(1)
print("PICTURE AROUND_CURVE TESTS PASSED")
