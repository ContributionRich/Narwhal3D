#!/usr/bin/env python3
"""`Flip` and `Dir`: reverse master-bearing open surfaces and curves on the exact master,
proxy, and persisted `reverse` recipe together, while keeping closed solids refused by name.

Run:
  scripts/run_suite.sh spike/test_flip_dir.py

Drives the REAL registered `Flip` and `Dir` commands on a real `NarwhalContext` and its
document/Undo stack (only Blender display hooks are stubbed).
"""
import importlib.util
import math
import os
import sys
import tempfile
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
import narwhal3d.kernel as kernel  # noqa: E402
from narwhal3d.kernel import occt_backend as occt  # noqa: E402

bridge.refresh_display_objects = lambda ctx, changes: True
bridge.note_display_changed = lambda names, removed=False: None

checks = 0
failures = []
skips = []


def check(cond, label):
    global checks
    checks += 1
    print(("  ok   " if cond else "  FAIL ") + label)
    if not cond:
        failures.append(label)


def skip(label, reason):
    skips.append((label, reason))
    print(f"  SKIP {label} ({reason})")


class _MiniModel:
    """Minimal r3.File3dm-backed model used ONLY when the Linux-only document observer
    is absent (e.g. Windows dev check). On Linux `./run_tests.sh`, real `NarwhalModel` runs."""

    def __init__(self):
        self.file = r3.File3dm()

    def add_object(self, geom, name):
        attr = r3.ObjectAttributes()
        attr.Name = name
        oid = self.file.Objects.Add(geom, attr)
        return str(oid), attr

    def replace_geometry(self, obj_id, geom):
        key = str(obj_id)
        fobj = self.file.Objects.FindId(key)
        if fobj is None:
            return False
        attrs = fobj.Attributes
        self.file.Objects.Delete(key)
        self.file.Objects.Add(geom, attrs)
        return True


class _MiniCtx:
    """Minimal NarwhalContext-compatible harness used ONLY when the Linux-only document
    observer is absent. Snapshots File3dm bytes so Undo/Redo are real document restores."""

    def __init__(self):
        self.model = _MiniModel()
        self.undo = types.SimpleNamespace(_undo=[], _redo=[])

    def geom_by_name(self, name):
        low = name.lower()
        for fobj in self.model.file.Objects:
            if (fobj.Attributes.Name or "").lower() == low:
                return fobj.Geometry
        return None

    def _snap(self):
        fd, tmp = tempfile.mkstemp(suffix=".3dm")
        os.close(fd)
        try:
            self.model.file.Write(tmp, 8)
            with open(tmp, "rb") as fh:
                return fh.read()
        finally:
            os.remove(tmp)

    def note_change(self, label):
        self.undo._undo.append((label, self._snap()))
        self.undo._redo.clear()

    def undo_last(self):
        if not self.undo._undo:
            return False
        label, snap = self.undo._undo.pop()
        self.undo._redo.append((label, self._snap()))
        self.model.file = r3.File3dm.FromByteArray(snap)
        return True

    def redo_last(self):
        if not self.undo._redo:
            return False
        label, snap = self.undo._redo.pop()
        self.undo._undo.append((label, self._snap()))
        self.model.file = r3.File3dm.FromByteArray(snap)
        return True

    def selected_objects(self):
        return []

    def rebuild_display(self):
        pass

    def select_by_names(self, names):
        pass


def real_ctx():
    """The real NarwhalModel with its native master store; never a silent stand-in."""
    ctx = commands.NarwhalContext(model.NarwhalModel())
    ctx.selected_objects = lambda: []
    ctx.rebuild_display = lambda: None
    ctx.select_by_names = lambda names: None
    return ctx


def run_cmd(ctx, cmd_name, names):
    cmd = type(commands.COMMANDS[cmd_name])()
    cmd.begin(ctx)
    for name in names:
        cmd.feed(name, ctx)
    return cmd.feed("", ctx)


def run_dir(ctx, names):
    """`Dir` as the reference program runs it (BH-0024): select, Enter shows the arrows and
    flips NOTHING, a click on each object flips it, Enter ends. Returns every message."""
    cmd = type(commands.COMMANDS["dir"])()
    cmd.begin(ctx)
    for name in names:
        cmd.feed(name, ctx)
    out = [cmd.feed("", ctx)[0] or ""]
    for name in names:              # the click on an object feeds its name (ui)
        out.append(cmd.feed(name, ctx)[0] or "")
    msg, done = cmd.feed("", ctx)
    return "\n".join(out + [msg or ""]), done


def proxy_face_normal(brep, face_index=0):
    face = brep.Faces[face_index]
    u = 0.5 * (face.Domain(0).T0 + face.Domain(0).T1)
    v = 0.5 * (face.Domain(1).T0 + face.Domain(1).T1)
    n = face.NormalAt(u, v)
    sign = -1.0 if face.OrientationIsReversed else 1.0
    mag = math.hypot(n.X, n.Y, n.Z)
    return (sign * n.X / mag, sign * n.Y / mag, sign * n.Z / mag)


def dot3(a, b):
    return a[0] * b[0] + a[1] * b[1] + a[2] * b[2]


def pt3(p):
    return (round(p.X, 9) + 0.0, round(p.Y, 9) + 0.0, round(p.Z, 9) + 0.0)


def make_open_plane():
    ps = r3.PlaneSurface(r3.Plane.WorldXY(), r3.Interval(0.0, 4.0), r3.Interval(0.0, 4.0))
    return r3.Brep.CreateFromSurface(ps)


def make_open_arc():
    return r3.Arc(r3.Point3d(0.0, 0.0, 0.0), 4.0, math.pi / 2.0).ToNurbsCurve()


print("1. Plain open surface, curve, closed solid, and opaque master")
ctx = real_ctx()
ctx.model.add_object(make_open_plane(), "OpenPlane")
ctx.model.add_object(make_open_arc(), "OpenArc")
ctx.model.add_object(bridge.make_box((0, 0, 0), (4, 4, 0), 4.0), "ClosedBox")

n0 = proxy_face_normal(ctx.geom_by_name("OpenPlane"))
depth = len(ctx.undo._undo)
msg, done = run_cmd(ctx, "flip", ["OpenPlane"])
n1 = proxy_face_normal(ctx.geom_by_name("OpenPlane"))
check(done and "1 object flipped" in msg and dot3(n0, n1) < -0.999999,
      f"Flip reverses plain open surface normal ({msg!r}, dot={dot3(n0, n1):.6f})")
check(len(ctx.undo._undo) == depth + 1, "one Undo step recorded for Flip")

msg2, done2 = run_dir(ctx, ["OpenPlane"])
n2 = proxy_face_normal(ctx.geom_by_name("OpenPlane"))
check(done2 and "1 object flipped" in msg2 and dot3(n0, n2) > 0.999999,
      f"Dir flips open surface back to original normal (dot={dot3(n0, n2):.6f})")

ctx.undo_last()
check(dot3(n0, proxy_face_normal(ctx.geom_by_name("OpenPlane"))) < -0.999999,
      "Undo restores previous flipped state")
ctx.undo_last()
check(dot3(n0, proxy_face_normal(ctx.geom_by_name("OpenPlane"))) > 0.999999,
      "Second Undo restores original orientation")

s0 = pt3(ctx.geom_by_name("OpenArc").PointAtStart)
e0 = pt3(ctx.geom_by_name("OpenArc").PointAtEnd)
msg, done = run_dir(ctx, ["OpenArc"])
s1 = pt3(ctx.geom_by_name("OpenArc").PointAtStart)
e1 = pt3(ctx.geom_by_name("OpenArc").PointAtEnd)
check(done and "reversed" in msg and s1 == e0 and e1 == s0,
      f"Dir reverses plain open arc and swaps start/end ({s0}->{e0} became {s1}->{e1})")
ctx.undo_last()
check(pt3(ctx.geom_by_name("OpenArc").PointAtStart) == s0
      and pt3(ctx.geom_by_name("OpenArc").PointAtEnd) == e0,
      "Undo restores plain open arc start/end")

depth = len(ctx.undo._undo)
box_before = ctx.geom_by_name("ClosedBox").Faces[0].OrientationIsReversed
msg, done = run_cmd(ctx, "flip", ["ClosedBox"])
check(done and "0 objects flipped" in msg and "closed solid" in msg
      and ctx.geom_by_name("ClosedBox").Faces[0].OrientationIsReversed == box_before
      and len(ctx.undo._undo) == depth,
      f"Closed solid is refused by name with nothing changed and no Undo step ({msg!r})")

# Opaque non-OCCT master is refused by name without mutating the proxy.
real_master_of = kernel.master_of
kernel.master_of = lambda g: object() if isinstance(g, r3.Curve) else None
try:
    depth = len(ctx.undo._undo)
    msg, done = run_cmd(ctx, "flip", ["OpenArc"])
    check(done and "0 objects flipped" in msg and "has an analytic master" in msg
          and pt3(ctx.geom_by_name("OpenArc").PointAtStart) == s0
          and len(ctx.undo._undo) == depth,
          f"Opaque non-OCCT master is refused by name without changing proxy ({msg!r})")
finally:
    kernel.master_of = real_master_of


print()
print("2. Master-bearing open surface & curve bridge contract (deterministic host harness)")


class _FakeMaster:
    def __init__(self, shape_type, sign=1, closed=False):
        self.shape_type = shape_type
        self.sign = sign
        self.closed = closed

    def ShapeType(self):
        return types.SimpleNamespace(name=self.shape_type)


class _FakeOcct:
    def reverse(self, shape):
        if shape.shape_type in ("TopAbs_SOLID", "TopAbs_COMPSOLID"):
            raise kernel.KernelError(
                'the "reverse" recipe: is a closed solid -- closed solids cannot be flipped inward'
            )
        if shape.closed:
            raise kernel.KernelError(
                'the "reverse" recipe: is a closed shell -- closed solids cannot be flipped inward'
            )
        return _FakeMaster(shape.shape_type, -shape.sign, shape.closed)

    def from_recipe(self, recipe):
        if recipe.get("kind") == "reverse":
            return self.reverse(self.from_recipe(recipe["a"]))
        if recipe.get("kind") == "extrusion":
            return _FakeMaster("TopAbs_FACE", 1, False)
        if recipe.get("kind") == "native_master":
            return _FakeMaster("TopAbs_EDGE", 1, False)
        raise kernel.KernelError(f"unexpected fake recipe {recipe!r}")


_fake_store = {}
_fake_counter = [0]
_fake_occt = _FakeOcct()


def _fake_register(geom, shape):
    _fake_counter[0] += 1
    key = f"fake-master-{_fake_counter[0]}"
    _fake_store[key] = shape
    geom.SetUserString("Narwhal3D:KernelShape", key)
    return key


def _fake_master_of(geom):
    key = geom.GetUserString("Narwhal3D:KernelShape")
    return _fake_store.get(key) if key else None


def _fake_proxy(shape):
    b = make_open_plane()
    if shape.sign < 0:
        b.Flip()
    return b


orig_master_of = kernel.master_of
orig_register = kernel.register_master
orig_is_occt = kernel._is_occt_shape
orig_occt_fn = bridge._occt
orig_proxy_fn = bridge._proxy_from_occt
try:
    kernel.master_of = _fake_master_of
    kernel.register_master = _fake_register
    kernel._is_occt_shape = lambda v: isinstance(v, _FakeMaster)
    bridge._occt = lambda: _fake_occt
    bridge._proxy_from_occt = _fake_proxy

    # Fake masters live only in this harness's monkeypatched store, so the real model's
    # native master registry cannot snapshot them: section 2 uses the deterministic
    # mini context explicitly. Section 3 covers the real model and native store.
    ctx2 = _MiniCtx()
    open_srf = make_open_plane()
    orig_recipe = {"kind": "extrusion", "profile": {"ctype": "arc"}, "dir": [0, 0, 4], "solid": False}
    kernel.record_recipe(open_srf, orig_recipe)
    _fake_register(open_srf, _FakeMaster("TopAbs_FACE", 1, False))
    ctx2.model.add_object(open_srf, "MasterSrf")

    # Duplicate isolation: flipping a copy must not touch the original's master.
    dup = open_srf.Duplicate()
    orig_key = open_srf.GetUserString("Narwhal3D:KernelShape")
    flipped_dup = bridge.reverse_geometry(dup)
    check(kernel.master_of(open_srf).sign == 1 and kernel.master_of(flipped_dup).sign == -1
          and flipped_dup.GetUserString("Narwhal3D:KernelShape") != orig_key,
          "reverse_geometry allocates a fresh master key and leaves original untouched")

    # FlipCmd on master-bearing open surface: master, proxy, and recipe all update together.
    depth2 = len(ctx2.undo._undo)
    msg, done = run_cmd(ctx2, "flip", ["MasterSrf"])
    cur = ctx2.geom_by_name("MasterSrf")
    rec1 = kernel.recipe_of(cur)
    check(done and "1 object flipped" in msg
          and kernel.master_of(cur).sign == -1
          and cur.Faces[0].OrientationIsReversed is True
          and rec1 == {"kind": "reverse", "a": orig_recipe},
          f"MasterSrf Flip updates master (-1), proxy (reversed), and recipe ({rec1!r})")

    # Simulated save/reload: recipe replays to reversed master.
    fd, tmp = tempfile.mkstemp(suffix=".3dm")
    os.close(fd)
    try:
        ctx2.model.file.Write(tmp, 8)
        reloaded = r3.File3dm.Read(tmp)
        reloaded_geom = next(o.Geometry for o in reloaded.Objects if o.Attributes.Name == "MasterSrf")
        reloaded_rec = kernel.recipe_of(reloaded_geom)
        rebuilt = _fake_occt.from_recipe(reloaded_rec)
        check(reloaded_rec == {"kind": "reverse", "a": orig_recipe} and rebuilt.sign == -1,
              "Save/reload preserves `reverse` recipe and replays reversed master")
    finally:
        os.remove(tmp)

    # Flip twice restores original master and proxy orientation.
    run_cmd(ctx2, "flip", ["MasterSrf"])
    cur2 = ctx2.geom_by_name("MasterSrf")
    check(kernel.master_of(cur2).sign == 1 and cur2.Faces[0].OrientationIsReversed is False,
          "Flip twice restores master sign (+1) and proxy orientation")

    # Undo twice restores flipped then original master, proxy, and recipe.
    ctx2.undo_last()
    cur_u1 = ctx2.geom_by_name("MasterSrf")
    check(kernel.master_of(cur_u1).sign == -1
          and cur_u1.Faces[0].OrientationIsReversed is True
          and kernel.recipe_of(cur_u1) == {"kind": "reverse", "a": orig_recipe},
          "First Undo restores flipped master, proxy, and reverse recipe")
    ctx2.undo_last()
    cur_u0 = ctx2.geom_by_name("MasterSrf")
    check(kernel.master_of(cur_u0).sign == 1
          and cur_u0.Faces[0].OrientationIsReversed is False
          and kernel.recipe_of(cur_u0) == orig_recipe
          and len(ctx2.undo._undo) == depth2,
          "Second Undo restores original master, proxy, and recipe")

    # Master-bearing curve: Dir reverses master, proxy, and recipe; Undo restores all three.
    mcurve = make_open_arc()
    # Real producers (occt_backend native_master recipe) always name the encoding; since
    # 9661341f the document compacts it to a native_master_ref and recipe_of() expands it
    # back with the encoding explicit, so the fixture carries it like production does.
    c_recipe = {"kind": "native_master", "encoding": "OCCT BinTools", "data": "AAAA"}
    kernel.record_recipe(mcurve, c_recipe)
    _fake_register(mcurve, _FakeMaster("TopAbs_EDGE", 1, False))
    ctx2.model.add_object(mcurve, "MasterCrv")
    cs0, ce0 = pt3(mcurve.PointAtStart), pt3(mcurve.PointAtEnd)
    msg, done = run_dir(ctx2, ["MasterCrv"])
    mc1 = ctx2.geom_by_name("MasterCrv")
    check(done and "reversed" in msg
          and kernel.master_of(mc1).sign == -1
          and pt3(mc1.PointAtStart) == ce0 and pt3(mc1.PointAtEnd) == cs0
          and kernel.recipe_of(mc1) == {"kind": "reverse", "a": c_recipe},
          "MasterCrv Dir reverses master, swaps proxy start/end, and records reverse recipe")
    ctx2.undo_last()
    mc0 = ctx2.geom_by_name("MasterCrv")
    check(kernel.master_of(mc0).sign == 1
          and pt3(mc0.PointAtStart) == cs0 and pt3(mc0.PointAtEnd) == ce0
          and kernel.recipe_of(mc0) == c_recipe,
          "Undo restores MasterCrv master, proxy, and recipe")

    # Master-bearing closed solid is refused by name.
    msolid = make_open_plane()
    _fake_register(msolid, _FakeMaster("TopAbs_SOLID", 1, True))
    ctx2.model.add_object(msolid, "MasterSolid")
    depth_s = len(ctx2.undo._undo)
    msg, done = run_cmd(ctx2, "flip", ["MasterSolid"])
    check(done and "0 objects flipped" in msg and "closed solid" in msg
          and kernel.master_of(ctx2.geom_by_name("MasterSolid")).sign == 1
          and len(ctx2.undo._undo) == depth_s,
          f"Master-bearing closed solid is refused by name ({msg!r})")
finally:
    kernel.master_of = orig_master_of
    kernel.register_master = orig_register
    kernel._is_occt_shape = orig_is_occt
    bridge._occt = orig_occt_fn
    bridge._proxy_from_occt = orig_proxy_fn


print()
print("3. Real OCCT + native geometry_core end-to-end tests")
if not occt.available():
    skip("real OCCT master flip/reverse/reload/undo", occt.unavailable_reason())
else:
    from OCP.BRepAdaptor import BRepAdaptor_Curve, BRepAdaptor_Surface
    from OCP.BRepBuilderAPI import BRepBuilderAPI_MakeEdge
    from OCP.gp import gp_Pnt, gp_Vec
    from OCP.TopAbs import TopAbs_EDGE, TopAbs_REVERSED
    from OCP.TopExp import TopExp_Explorer
    from OCP.TopoDS import TopoDS

    def master_center_normal(shape):
        face = occt.unique_faces(shape)[0]
        sa = BRepAdaptor_Surface(face)
        u = 0.5 * (sa.FirstUParameter() + sa.LastUParameter())
        v = 0.5 * (sa.FirstVParameter() + sa.LastVParameter())
        p, du, dv = gp_Pnt(), gp_Vec(), gp_Vec()
        sa.D1(u, v, p, du, dv)
        n = du.Crossed(dv)
        if face.Orientation() == TopAbs_REVERSED:
            n.Reverse()
        mag = n.Magnitude()
        return (n.X() / mag, n.Y() / mag, n.Z() / mag)

    def proxy_master_agreement(brep, shape):
        """Dot of the proxy's oriented normal and the exact master normal at the SAME point.

        The proxy's domain midpoint and the master's UV midpoint are different points on a
        curved face, so comparing those two normals measures position, not orientation.
        """
        face = brep.Faces[0]
        u = 0.5 * (face.Domain(0).T0 + face.Domain(0).T1)
        v = 0.5 * (face.Domain(1).T0 + face.Domain(1).T1)
        pt = face.PointAt(u, v)
        _dist, _foot, mn = occt.closest_point_and_normal_on_shape(shape, (pt.X, pt.Y, pt.Z))
        return dot3(proxy_face_normal(brep), mn)

    def master_edge_endpoints(shape):
        exp = TopExp_Explorer(shape, TopAbs_EDGE)
        edge = TopoDS.Edge(exp.Current())
        ad = BRepAdaptor_Curve(edge)
        p0 = ad.Value(ad.FirstParameter())
        p1 = ad.Value(ad.LastParameter())
        return ((round(p0.X(), 9) + 0.0, round(p0.Y(), 9) + 0.0, round(p0.Z(), 9) + 0.0),
                (round(p1.X(), 9) + 0.0, round(p1.Y(), 9) + 0.0, round(p1.Z(), 9) + 0.0))

    ctx3 = real_ctx()
    arc = make_open_arc()
    open_srf = bridge.extrude_curve(arc, 4.0, direction=(0.0, 0.0, 1.0), solid=False)
    ctx3.model.add_object(open_srf, "ArcExtrusion")

    m0 = kernel.master_of(ctx3.geom_by_name("ArcExtrusion"))
    ft0 = occt.face_types(m0)
    n0 = master_center_normal(m0)
    rec0 = kernel.recipe_of(ctx3.geom_by_name("ArcExtrusion"))

    msg, done = run_cmd(ctx3, "flip", ["ArcExtrusion"])
    g1 = ctx3.geom_by_name("ArcExtrusion")
    m1 = kernel.master_of(g1)
    n1 = master_center_normal(m1)
    check(done and "1 object flipped" in msg and dot3(n0, n1) < -0.999999,
          f"OCCT open arc extrusion Flip negates master normal (dot={dot3(n0, n1):.6f})")
    agree1 = proxy_master_agreement(g1, m1)
    # The proxy is the display mesh: its facet normal deviates by the chord angle (~2 deg
    # measured), while a wrong orientation reads ~-1. Orientation, not tessellation, is checked.
    check(agree1 > 0.99,
          f"Proxy oriented normal agrees with flipped master normal (dot={agree1:.6f})")
    check((kernel.recipe_of(g1) or {}).get("kind") == "reverse",
          f"Recipe wraps in reverse ({kernel.recipe_of(g1)!r})")

    # Save and reload with cleared master store.
    fd, tmp = tempfile.mkstemp(suffix=".3dm")
    os.close(fd)
    try:
        ctx3.model.file.Write(tmp, 8)
        back = r3.File3dm.Read(tmp)
        geoms = [o.Geometry for o in back.Objects]
        kernel.forget_masters()
        restored, lost = bridge.rehydrate_document(geoms)
        m_reloaded = kernel.master_of(geoms[0])
        check(restored == 1 and lost == 0 and m_reloaded is not None
              and dot3(n0, master_center_normal(m_reloaded)) < -0.999999,
              "Save/reload rebuilds flipped master via native `reverse` recipe")
    finally:
        os.remove(tmp)

    # Re-register live master for double-flip and Undo checks.
    ctx3_2 = real_ctx()
    open_srf2 = bridge.extrude_curve(arc, 4.0, direction=(0.0, 0.0, 1.0), solid=False)
    ctx3_2.model.add_object(open_srf2, "ArcExtrusion2")
    m2_0 = kernel.master_of(ctx3_2.geom_by_name("ArcExtrusion2"))
    n2_0 = master_center_normal(m2_0)
    ft2_0 = occt.face_types(m2_0)
    rec2_0 = kernel.recipe_of(ctx3_2.geom_by_name("ArcExtrusion2"))

    run_cmd(ctx3_2, "flip", ["ArcExtrusion2"])
    run_cmd(ctx3_2, "flip", ["ArcExtrusion2"])
    m2_2 = kernel.master_of(ctx3_2.geom_by_name("ArcExtrusion2"))
    check(occt.face_types(m2_2) == ft2_0 and dot3(n2_0, master_center_normal(m2_2)) > 0.999999,
          "Flip twice restores original OCCT master face types and normal")

    # One Undo from single flip restores original master, proxy, and recipe.
    ctx3_3 = real_ctx()
    open_srf3 = bridge.extrude_curve(arc, 4.0, direction=(0.0, 0.0, 1.0), solid=False)
    ctx3_3.model.add_object(open_srf3, "ArcExtrusion3")
    n3_0 = master_center_normal(kernel.master_of(ctx3_3.geom_by_name("ArcExtrusion3")))
    rec3_0 = kernel.recipe_of(ctx3_3.geom_by_name("ArcExtrusion3"))
    run_cmd(ctx3_3, "flip", ["ArcExtrusion3"])
    ctx3_3.undo_last()
    g3_u = ctx3_3.geom_by_name("ArcExtrusion3")
    check(dot3(n3_0, master_center_normal(kernel.master_of(g3_u))) > 0.999999
          and proxy_master_agreement(g3_u, kernel.master_of(g3_u)) > 0.99
          and kernel.recipe_of(g3_u) == rec3_0,
          "One Undo restores original OCCT master, proxy, and recipe")

    # Master-bearing curve: Dir reverses both master edge and proxy curve.
    line_proxy = bridge.make_line((0, 0, 0), (10, 0, 0))
    edge_master = BRepBuilderAPI_MakeEdge(gp_Pnt(0.0, 0.0, 0.0), gp_Pnt(10.0, 0.0, 0.0)).Edge()
    kernel.record_recipe(line_proxy, occt.native_master_recipe(edge_master))
    kernel.register_master(line_proxy, edge_master)
    ctx3_3.model.add_object(line_proxy, "MasterLine")
    ms0, me0 = master_edge_endpoints(kernel.master_of(ctx3_3.geom_by_name("MasterLine")))
    msg, done = run_dir(ctx3_3, ["MasterLine"])
    gl1 = ctx3_3.geom_by_name("MasterLine")
    ms1, me1 = master_edge_endpoints(kernel.master_of(gl1))
    check(done and "reversed" in msg
          and ms1 == me0 and me1 == ms0
          and pt3(gl1.PointAtStart) == me0 and pt3(gl1.PointAtEnd) == ms0,
          f"OCCT master-bearing curve Dir swaps master and proxy start/end ({ms1}->{me1})")

    # Master-bearing closed solid is refused by name.
    circle = bridge.make_circle((0, 0, 0), 3.0)
    solid_cyl = bridge.extrude_curve(circle, 5.0, direction=(0.0, 0.0, 1.0), solid=True)
    ctx3_3.model.add_object(solid_cyl, "SolidCyl")
    depth_c = len(ctx3_3.undo._undo)
    msg, done = run_cmd(ctx3_3, "flip", ["SolidCyl"])
    check(done and "0 objects flipped" in msg and "closed solid" in msg
          and len(ctx3_3.undo._undo) == depth_c,
          f"OCCT closed solid is refused by name with no Undo step ({msg!r})")

print()
print("=" * 60)
if skips:
    print(f"SKIPPED {len(skips)} OCCT-dependent section(s):")
    for label, reason in skips:
        print(f"  - {label}: {reason}")
if failures:
    print(f"{len(failures)} of {checks} CHECKS FAILED:")
    for label in failures:
        print("  -", label)
    sys.exit(1)
print(f"FLIP/DIR TESTS PASSED ({checks} checks)")
