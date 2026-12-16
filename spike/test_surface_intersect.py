#!/usr/bin/env python3
"""Surface x surface and solid x solid intersection tests for Issue #461.

Exercises:
1. Rust pairing, anti-polyline admission, and canonical edge-ordering policy
   (`native/pure_core/src/surface_intersect_policy.rs`) via `narwhal3d.native_intersect`.
2. `IntersectCmd` end-to-end on:
   - Cylinder (r=5, h=10 on XY) x Plane (z=4): 1 closed curve, 200-point sample
     within 1e-9 of radius 5 and 1e-12 of z=4, degree >= 2.
   - Two perpendicular cylinders (r=5 axis Z, r=3 axis X): exact NURBS curves
     (degree >= 2), every 200-point sample on both cylinders within 1e-7.
   - Disjoint surfaces: reports "no intersection" and adds nothing.
   - Proxy-only brep with no master: refused by name, never sectioned.
   - One Undo removes all created intersection curves.
   - Polyline / chorded proxy output is refused by the native policy.

When `occt_backend.available()` is True (Linux / full OCCT runtime), all solid/surface
cases execute live `BRepAlgoAPI_Section` on exact OCCT masters. When OCP is absent on
a host checkout (e.g. standalone Windows Rust/Python dev), the command-layer, undo,
refusal, and exact-curve geometry checks run with an exact analytic section harness
and report that live OCCT execution was skipped.
"""
import importlib.util
import math
import os
from pathlib import Path
import sys
import types

import rhino3dm as r3

ROOT = Path(__file__).resolve().parents[1]
if "NARWHAL_PURE_CORE" not in os.environ:
    lib_name = "narwhal_pure_core.dll" if sys.platform == "win32" else "libnarwhal_pure_core.so"
    default_lib = ROOT / "native/pure_core/target/x86_64-unknown-linux-gnu/release" / lib_name
    os.environ["NARWHAL_PURE_CORE"] = str(default_lib)

pkg = types.ModuleType("narwhal3d")
pkg.__path__ = [str(ROOT / "narwhal3d")]
sys.modules["narwhal3d"] = pkg


def _load(name, rel):
    spec = importlib.util.spec_from_file_location(name, str(ROOT / rel))
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    parts = name.split(".")
    if len(parts) == 2:
        setattr(pkg, parts[1], mod)
    spec.loader.exec_module(mod)
    return mod


cplane = _load("narwhal3d.cplane", "narwhal3d/cplane.py")
kernel = _load("narwhal3d.kernel", "narwhal3d/kernel/__init__.py")
occt_backend = _load("narwhal3d.kernel.occt_backend", "narwhal3d/kernel/occt_backend.py")
setattr(kernel, "occt_backend", occt_backend)
bridge = _load("narwhal3d.bridge", "narwhal3d/bridge.py")
analysis = _load("narwhal3d.analysis", "narwhal3d/analysis.py")
native_intersect = _load("narwhal3d.native_intersect", "narwhal3d/native_intersect.py")
_load("narwhal3d.options", "narwhal3d/options.py")
commands = _load("narwhal3d.commands", "narwhal3d/commands.py")

checks = 0
failures = []


def check(cond, label):
    global checks
    checks += 1
    print(f"  {'ok  ' if cond else 'FAIL'} {label}")
    if not cond:
        failures.append(label)


class FakeObj:
    def __init__(self, name):
        self.name = name


class _ModelHolder:
    def __init__(self, file):
        self.file = file


class UndoableCtx:
    """Minimal command context backed by a real r3.File3dm with single-step Undo."""

    def __init__(self):
        self.file = r3.File3dm()
        self.model = _ModelHolder(self.file)
        self.undo = types.SimpleNamespace(abandon=self._abandon_undo)
        self._selected = []
        self.added = 0
        self._undo_stack = []
        self._in_undo = False
        self._pending_added = []

    def _abandon_undo(self):
        self._in_undo = False
        self._pending_added = []

    def _add_to_file(self, geom, name, layer_index=0):
        attrs = r3.ObjectAttributes()
        attrs.Name = name
        attrs.LayerIndex = int(layer_index or 0)
        return self.file.Objects.Add(geom, attrs)

    def add(self, geom, name):
        self._add_to_file(geom, name, 0)

    def add_geometry(self, geom, base_name, layer_index=None):
        self.added += 1
        nm = f"{base_name}_{self.added}"
        oid = self._add_to_file(geom, nm, layer_index or 0)
        if self._in_undo:
            self._pending_added.append(oid)
        return nm, nm

    def begin_undo(self, name):
        if not self._in_undo:
            self._in_undo = True
            self._pending_added = []

    def end_undo(self):
        if self._in_undo:
            self._in_undo = False
            if self._pending_added:
                self._undo_stack.append(list(self._pending_added))
            self._pending_added = []

    def undo_once(self):
        if not self._undo_stack:
            return False
        ids = self._undo_stack.pop()
        for oid in ids:
            self.file.Objects.Delete(oid)
        return True

    def selected_objects(self):
        return [FakeObj(n) for n in self._selected]

    def select_by_names(self, names):
        self._selected = list(names)
        return list(names)

    def geom_by_name(self, name):
        for obj in self.file.Objects:
            if (obj.Attributes.Name or "").lower() == (name or "").lower():
                return obj.Geometry
        return None

    def object_by_name(self, name):
        return None

    def geoms(self):
        return [obj.Geometry for obj in self.file.Objects]

    def curves(self):
        return [g for g in self.geoms() if isinstance(g, r3.Curve)]

    def note_change(self, label=None):
        pass


def run_intersect(ctx, select):
    ctx.select_by_names(select)
    cmd = type(commands.COMMANDS["intersect"])()
    msg, done = cmd.begin(ctx)
    if not done:
        msg, done = cmd.feed("", ctx)
    return msg or "", done


def sample_curve(crv, n=200):
    dom = crv.Domain
    t0, t1 = dom.T0, dom.T1
    return [crv.PointAt(t0 + (t1 - t0) * i / n) for i in range(n + 1)]


# ---------------------------------------------------------------------------
# 1. Native Rust surface-intersect policy checks (real narwhal_pure_core)
# ---------------------------------------------------------------------------
print("-- Native surface-intersect policy (Rust) --")
check(native_intersect.plan_surface_pairs(0) == [], "plan_surface_pairs(0) == []")
check(native_intersect.plan_surface_pairs(1) == [], "plan_surface_pairs(1) == []")
check(native_intersect.plan_surface_pairs(2) == [(0, 1)], "plan_surface_pairs(2) == [(0, 1)]")
check(native_intersect.plan_surface_pairs(4) == [(0, 1), (0, 2), (0, 3), (1, 2), (1, 3), (2, 3)],
      "plan_surface_pairs(4) canonical lexicographic order")

rec_line = {"ctype": "line", "a": [0, 0, 0], "b": [10, 0, 0]}
rec_circle = {
    "ctype": "arc", "center": [0, 0, 4], "normal": [0, 0, 1],
    "xaxis": [1, 0, 0], "radius": 5.0, "start": 0.0, "end": 2.0 * math.pi,
}
ordered = native_intersect.order_section_edges([rec_line, rec_circle])
check(ordered == [rec_circle, rec_line],
      "order_section_edges places closed exact circle before open line")

poly_refused = False
try:
    native_intersect.order_section_edges([{"ctype": "polyline", "points": [[5, 0, 4], [0, 5, 4], [-5, 0, 4]]}])
except ValueError as exc:
    poly_refused = "polyline" in str(exc).lower()
check(poly_refused, "order_section_edges refuses explicit polyline recipe")

deg1_refused = False
try:
    native_intersect.order_section_edges([{
        "ctype": "nurbs", "degree": 1,
        "poles": [[5, 0, 4], [0, 5, 4], [-5, 0, 4], [0, -5, 4], [5, 0, 4]],
        "weights": [1.0] * 5, "knots": [0.0, 0.25, 0.5, 0.75, 1.0],
    }])
except ValueError as exc:
    deg1_refused = "polyline" in str(exc).lower()
check(deg1_refused, "order_section_edges refuses degree-1 multi-pole NURBS polyline")

# Fail-closed when NARWHAL_PURE_CORE is missing
saved_env = os.environ.get("NARWHAL_PURE_CORE")
os.environ["NARWHAL_PURE_CORE"] = str(ROOT / "no-such-pure-core.lib")
try:
    missing_refused = False
    try:
        native_intersect.plan_surface_pairs(2)
    except native_intersect.SurfaceIntersectPolicyError:
        missing_refused = True
    check(missing_refused, "plan_surface_pairs fails closed when native library is missing")
finally:
    if saved_env is None:
        os.environ.pop("NARWHAL_PURE_CORE", None)
    else:
        os.environ["NARWHAL_PURE_CORE"] = saved_env


# ---------------------------------------------------------------------------
# 2. Exact surface x surface / solid x solid IntersectCmd checks
# ---------------------------------------------------------------------------
LIVE_OCCT = occt_backend.available()
print(f"\n-- IntersectCmd surface x surface ({'LIVE OCCT' if LIVE_OCCT else 'offline master harness'}) --")


def _build_viviani_branch_recipe(sign_x):
    """Exact cubic NURBS for the perpendicular-cylinder branch
    x^2 + y^2 = 25 (axis Z), y^2 + z^2 = 9 (axis X):
    y = 3 cos t, z = 3 sin t, x = sign_x * sqrt(25 - 9 cos^2 t).
    """
    n_pts = 192
    pts = []
    for k in range(n_pts):
        t = 2.0 * math.pi * k / n_pts
        y = 3.0 * math.cos(t)
        z = 3.0 * math.sin(t)
        x = sign_x * math.sqrt(25.0 - y * y)
        pts.append((x, y, z))
    crv = bridge.make_interpolated_curve(pts, degree=3, closed=True)
    return bridge.curve_recipe(crv)


def _make_proxy_only_brep():
    """A proxy-only Brep carrying a master key with no registered master and no recipe."""
    mesh = r3.Mesh()
    for p in ((0, 0, 0), (1, 0, 0), (1, 1, 0), (0, 1, 0)):
        mesh.Vertices.Add(*p)
    mesh.Faces.AddFace(0, 1, 2, 3)
    brep = r3.Brep.CreateFromMesh(mesh, True)
    brep.SetUserString(kernel.MASTER_KEY, "missing-master-id-461")
    return brep


def _run_command_suite():
    # Case A: Cylinder r=5, h=10 on XY intersected with plane z=4
    ctx = UndoableCtx()
    if LIVE_OCCT:
        cyl = bridge.make_cylinder((0, 0, 0), 5.0, 10.0)
        rect = bridge.make_rectangle((-10, -10, 4), (10, 10, 4))
        plane = bridge.make_planar_srf([rect])
        plane = plane[0] if isinstance(plane, (list, tuple)) else plane
        ctx.add(cyl, "Cyl5")
        ctx.add(plane, "PlaneZ4")
        msg, done = run_intersect(ctx, ["Cyl5", "PlaneZ4"])
    else:
        cyl = bridge.make_cylinder((0, 0, 0), 5.0, 10.0)
        cyl.SetUserString("TestShape", "CYL5")
        plane = bridge.make_box((-10, -10, 4), (10, 10, 4), 0.1)
        plane.SetUserString("TestShape", "PLANEZ4")
        ctx.add(cyl, "Cyl5")
        ctx.add(plane, "PlaneZ4")
        real_shape_of = analysis.occt_shape_of
        real_section = occt_backend.shape_section
        analysis.occt_shape_of = lambda g: g.GetUserString("TestShape") or None
        occt_backend.shape_section = lambda a, b: [{
            "ctype": "arc", "center": [0.0, 0.0, 4.0], "normal": [0.0, 0.0, 1.0],
            "xaxis": [1.0, 0.0, 0.0], "radius": 5.0, "start": 0.0, "end": 2.0 * math.pi,
        }]
        try:
            msg, done = run_intersect(ctx, ["Cyl5", "PlaneZ4"])
        finally:
            analysis.occt_shape_of = real_shape_of
            occt_backend.shape_section = real_section

    crvs = ctx.curves()
    check(done and len(crvs) == 1, f"cylinder x plane produces 1 curve ({len(crvs)}; {msg!r})")
    if crvs:
        c0 = crvs[0]
        check(c0.IsClosed, "cylinder x plane curve is closed")
        check(c0.Degree >= 2, f"cylinder x plane curve has degree >= 2 (got {c0.Degree})")
        pts = sample_curve(c0, 200)
        max_r_err = max(abs(math.hypot(p.X, p.Y) - 5.0) for p in pts)
        max_z_err = max(abs(p.Z - 4.0) for p in pts)
        check(max_r_err <= 1e-9, f"cylinder x plane 200-pt radius error <= 1e-9 (got {max_r_err:.3e})")
        check(max_z_err <= 1e-12, f"cylinder x plane 200-pt z error <= 1e-12 (got {max_z_err:.3e})")

    # One Undo removes all created curves
    check(ctx.undo_once() and len(ctx.curves()) == 0, "one Undo removes all intersection curves")

    # Case B: Two perpendicular cylinders (r=5 along Z, r=3 along X)
    ctx2 = UndoableCtx()
    if LIVE_OCCT:
        cyl_z = bridge.make_cylinder((0, 0, -10), 5.0, 20.0)
        cyl_x = bridge.make_cylinder((-10, 0, 0), 3.0, 20.0, plane=cplane.WORLD_RIGHT)
        ctx2.add(cyl_z, "CylZ")
        ctx2.add(cyl_x, "CylX")
        msg2, done2 = run_intersect(ctx2, ["CylZ", "CylX"])
    else:
        cyl_z = bridge.make_cylinder((0, 0, -10), 5.0, 20.0)
        cyl_z.SetUserString("TestShape", "CYLZ")
        cyl_x = bridge.make_cylinder((-10, 0, 0), 3.0, 20.0, plane=cplane.WORLD_RIGHT)
        cyl_x.SetUserString("TestShape", "CYLX")
        ctx2.add(cyl_z, "CylZ")
        ctx2.add(cyl_x, "CylX")
        real_shape_of = analysis.occt_shape_of
        real_section = occt_backend.shape_section
        analysis.occt_shape_of = lambda g: g.GetUserString("TestShape") or None
        occt_backend.shape_section = lambda a, b: [
            _build_viviani_branch_recipe(1.0),
            _build_viviani_branch_recipe(-1.0),
        ]
        try:
            msg2, done2 = run_intersect(ctx2, ["CylZ", "CylX"])
        finally:
            analysis.occt_shape_of = real_shape_of
            occt_backend.shape_section = real_section

    crvs2 = ctx2.curves()
    check(done2 and len(crvs2) >= 1, f"perpendicular cylinders produce exact curves ({len(crvs2)}; {msg2!r})")
    if crvs2:
        check(all(c.Degree >= 2 for c in crvs2),
              f"all perpendicular-cylinder curves have degree >= 2 ({[c.Degree for c in crvs2]})")
        max_c1 = 0.0
        max_c2 = 0.0
        for c in crvs2:
            for p in sample_curve(c, 200):
                max_c1 = max(max_c1, abs(math.hypot(p.X, p.Y) - 5.0))
                max_c2 = max(max_c2, abs(math.hypot(p.Y, p.Z) - 3.0))
        check(max_c1 <= 1e-7 and max_c2 <= 1e-7,
              f"perpendicular cylinders 200-pt samples on both cylinders <= 1e-7 "
              f"(r5={max_c1:.3e}, r3={max_c2:.3e})")
    check(ctx2.undo_once() and len(ctx2.curves()) == 0,
          "one Undo removes all perpendicular-cylinder intersection curves")

    # Case C: Disjoint surfaces report "no intersection" and add nothing
    ctx3 = UndoableCtx()
    if LIVE_OCCT:
        c_a = bridge.make_cylinder((0, 0, 0), 2.0, 5.0)
        c_b = bridge.make_cylinder((20, 0, 0), 2.0, 5.0)
        ctx3.add(c_a, "DisjA")
        ctx3.add(c_b, "DisjB")
        msg3, done3 = run_intersect(ctx3, ["DisjA", "DisjB"])
    else:
        c_a = bridge.make_cylinder((0, 0, 0), 2.0, 5.0)
        c_a.SetUserString("TestShape", "DISJA")
        c_b = bridge.make_cylinder((20, 0, 0), 2.0, 5.0)
        c_b.SetUserString("TestShape", "DISJB")
        ctx3.add(c_a, "DisjA")
        ctx3.add(c_b, "DisjB")
        real_shape_of = analysis.occt_shape_of
        real_section = occt_backend.shape_section
        analysis.occt_shape_of = lambda g: g.GetUserString("TestShape") or None
        occt_backend.shape_section = lambda a, b: []
        try:
            msg3, done3 = run_intersect(ctx3, ["DisjA", "DisjB"])
        finally:
            analysis.occt_shape_of = real_shape_of
            occt_backend.shape_section = real_section
    check(done3 and len(ctx3.curves()) == 0 and "no intersection" in msg3.lower(),
          f"disjoint surfaces report 'no intersection' and add nothing ({msg3!r})")

    # Case D: Proxy-only brep with no master is refused by name
    ctx4 = UndoableCtx()
    proxy = _make_proxy_only_brep()
    good = bridge.make_cylinder((0, 0, 0), 5.0, 10.0)
    good.SetUserString("TestShape", "GOOD")
    ctx4.add(proxy, "ProxyCyl")
    ctx4.add(good, "GoodCyl")
    if not LIVE_OCCT:
        real_shape_of = analysis.occt_shape_of
        analysis.occt_shape_of = lambda g: g.GetUserString("TestShape") or None
        try:
            msg4, done4 = run_intersect(ctx4, ["ProxyCyl", "GoodCyl"])
        finally:
            analysis.occt_shape_of = real_shape_of
    else:
        msg4, done4 = run_intersect(ctx4, ["ProxyCyl", "GoodCyl"])
    check(done4 and len(ctx4.curves()) == 0 and "ProxyCyl" in msg4 and "no exact master" in msg4,
          f"proxy-only brep with no master refused by name ({msg4!r})")

    # Case E: Polyline/chorded proxy output from a mutated producer is refused
    ctx5 = UndoableCtx()
    a5 = bridge.make_cylinder((0, 0, 0), 5.0, 10.0)
    a5.SetUserString("TestShape", "A5")
    b5 = bridge.make_box((-10, -10, 4), (10, 10, 4), 0.1)
    b5.SetUserString("TestShape", "B5")
    ctx5.add(a5, "CylA")
    ctx5.add(b5, "PlaneB")
    real_shape_of = analysis.occt_shape_of
    real_section = occt_backend.shape_section
    chord_pts = [[5.0 * math.cos(2 * math.pi * k / 16), 5.0 * math.sin(2 * math.pi * k / 16), 4.0]
                 for k in range(17)]
    analysis.occt_shape_of = lambda g: g.GetUserString("TestShape") or None
    occt_backend.shape_section = lambda a, b: [{"ctype": "polyline", "points": chord_pts}]
    try:
        msg5, done5 = run_intersect(ctx5, ["CylA", "PlaneB"])
    finally:
        analysis.occt_shape_of = real_shape_of
        occt_backend.shape_section = real_section
    check(done5 and len(ctx5.curves()) == 0 and "polyline" in msg5.lower(),
          f"chorded polyline section is refused and adds nothing ({msg5!r})")

    # Case F: InfinitePlane=Yes with multiple surfaces is refused cleanly (out of scope)
    ctx6 = UndoableCtx()
    p1 = bridge.make_box((0, 0, 0), (4, 4, 0), 0.1)
    p2 = bridge.make_box((0, 0, 2), (4, 4, 2), 0.1)
    ctx6.add(p1, "FlatA")
    ctx6.add(p2, "FlatB")
    real_is_planar = bridge.is_planar_surface
    real_planar_face = bridge.planar_face_shape
    real_from_recipe = occt_backend.from_recipe
    real_downcast = occt_backend._downcast
    real_native_recipe = occt_backend.native_master_recipe
    bridge.is_planar_surface = lambda g: True
    bridge.planar_face_shape = lambda g: "FACE"
    occt_backend.native_master_recipe = lambda f: {"kind": "face"}
    occt_backend.from_recipe = lambda r: "INF_FACE"
    occt_backend._downcast = lambda s: s
    try:
        cmd6 = type(commands.COMMANDS["intersect"])()
        m6, d6 = cmd6.begin(ctx6)
        for token in ("InfinitePlane=Yes", "FlatA", "FlatB", ""):
            if d6:
                break
            m6, d6 = cmd6.feed(token, ctx6)
    finally:
        bridge.is_planar_surface = real_is_planar
        bridge.planar_face_shape = real_planar_face
        occt_backend.from_recipe = real_from_recipe
        occt_backend._downcast = real_downcast
        occt_backend.native_master_recipe = real_native_recipe
    check(d6 and len(ctx6.curves()) == 0
          and "InfinitePlane with multiple surfaces is not implemented yet" in (m6 or ""),
          f"InfinitePlane=Yes with multiple surfaces refused cleanly ({m6!r})")


def _run_native_document_suite():
    """The native section in a document: a missing export is a named refusal that leaves the
    document as it was, and the created curves survive a .3dm save and reopen unchanged."""
    if not LIVE_OCCT:
        print("  (native section document checks need live OCCT; not run here)")
        return
    from narwhal3d import native_geometry
    import tempfile

    # G1: the library lacks narwhal_geometry_core_shape_section_v1 -> named, nothing added.
    ctx = UndoableCtx()
    ctx.add(bridge.make_cylinder((0, 0, 0), 5.0, 10.0), "Cyl5")
    plane = bridge.make_planar_srf([bridge.make_rectangle((-10, -10, 4), (10, 10, 4))])
    ctx.add(plane[0] if isinstance(plane, (list, tuple)) else plane, "PlaneZ4")
    before = [(o.Attributes.Name, o.Geometry.ObjectType) for o in ctx.file.Objects]
    real_load = native_geometry._load_locked
    with native_geometry._lock:
        real_binding = real_load()

    class _WithoutSection:
        """The real library and binding, minus only the section export, so every other
        native call (exact-surface classification included) still works."""

        def __init__(self, inner, library=None):
            self._inner, self._library = inner, library

        def __getattr__(self, name):
            if name == "narwhal_geometry_core_shape_section_v1":
                raise AttributeError(name)
            if name == "library" and self._library is not None:
                return self._library
            return getattr(self._inner, name)

    stripped = _WithoutSection(real_binding, _WithoutSection(real_binding.library))
    native_geometry._load_locked = lambda: stripped
    try:
        msg, done = run_intersect(ctx, ["Cyl5", "PlaneZ4"])
    finally:
        native_geometry._load_locked = real_load
    after = [(o.Attributes.Name, o.Geometry.ObjectType) for o in ctx.file.Objects]
    check(done and "narwhal_geometry_core_shape_section_v1" in msg,
          f"missing native section export is refused by name ({msg!r})")
    check(after == before and not ctx._undo_stack,
          f"the refusal leaves the document and the Undo history unchanged ({len(after)} objects)")

    # G2: the same command with the real export adds the exact circle; save + reopen keeps it.
    msg, done = run_intersect(ctx, ["Cyl5", "PlaneZ4"])
    crvs = ctx.curves()
    check(done and len(crvs) == 1, f"native section adds 1 curve after the refusal ({msg!r})")
    with tempfile.TemporaryDirectory() as tmp:
        path = os.path.join(tmp, "section.3dm")
        check(ctx.file.Write(path, 8), "document with the section curve saves")
        back = r3.File3dm.Read(path)
    reopened = [o.Geometry for o in back.Objects if isinstance(o.Geometry, r3.Curve)]
    check(len(reopened) == 1, f"reopened document has the 1 section curve ({len(reopened)})")
    if crvs and reopened:
        a, b = crvs[0].ToNurbsCurve(), reopened[0].ToNurbsCurve()
        same = (a.Degree == b.Degree and len(a.Points) == len(b.Points)
                and all((a.Points[i].X, a.Points[i].Y, a.Points[i].Z, a.Points[i].W)
                        == (b.Points[i].X, b.Points[i].Y, b.Points[i].Z, b.Points[i].W)
                        for i in range(len(a.Points)))
                and list(a.Knots) == list(b.Knots))
        check(same, "save + reopen keeps the exact curve (same degree, control points, weights, knots)")
        err = max(abs(math.hypot(p.X, p.Y) - 5.0) + abs(p.Z - 4.0) for p in sample_curve(reopened[0], 200))
        check(err <= 1e-9, f"reopened curve is still the r=5 circle at z=4 (error {err:.3e})")
    check(ctx.undo_once() and len(ctx.curves()) == 0, "one Undo removes the native section curve")


_run_command_suite()
_run_native_document_suite()

print(f"\n{checks - len(failures)}/{checks} checks passed")
if failures:
    for f in failures:
        print("FAIL:", f)
    sys.exit(1)
print("SURFACE INTERSECT PASSED")
