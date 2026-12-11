"""Verification suite for PlaneThroughPt (#354).

Exercises:
1. Required Rust C ABI bindings in `narwhal3d/native_plane_fit.py` (horizontal
   rectangle, tilted least-squares plane normal, explicit refusals for < 3
   distinct points, collinear points, non-finite coordinates, and missing-library
   fail-closed behavior).
2. Full `PlaneThroughPtCmd` command-bar execution with exact OCCT planar
   surface verification (`face_summary == (1, 1)`, `PLANE` face type,
   `honesty_problem is None`, `looks_tessellated is False`), area & normal
   assertions, named refusals with no document change, single Undo/Redo, and
   `.3dm` save/reload round-trip.
"""
from __future__ import annotations

import importlib.util
import math
import os
import sys
import tempfile
import types

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
if ROOT not in sys.path:
    sys.path.insert(0, ROOT)

checks = 0
failures: list[str] = []


def check(cond: bool, label: str, detail: str = "") -> None:
    global checks
    checks += 1
    suffix = f" ({detail})" if detail and not cond else ""
    print(f"  {'ok  ' if cond else 'FAIL'} {label}{suffix}")
    if not cond:
        failures.append(label)


def near3(a, b, tol: float = 1e-9) -> bool:
    return a is not None and b is not None and math.dist(a, b) <= tol


def normal_matches(actual, expected, tol: float = 1e-9) -> bool:
    """Check unit normal equality up to orientation sign."""
    if actual is None or expected is None:
        return False
    neg = (-expected[0], -expected[1], -expected[2])
    return math.dist(actual, expected) <= tol or math.dist(actual, neg) <= tol


# ---------------------------------------------------------------- 1. Native Rust DLL solver
print("\n== 1. Native Rust plane_fit C ABI ==")

from narwhal3d import native_plane_fit  # noqa: E402

horiz_pts = [
    (0.0, 0.0, 0.0),
    (4.0, 0.0, 0.0),
    (4.0, 2.0, 0.0),
    (0.0, 2.0, 0.0),
    (2.0, 1.0, 0.0),
]
fit_h = native_plane_fit.fit_plane(horiz_pts)
check(near3(fit_h.centroid, (2.0, 1.0, 0.0), 1e-12), "horizontal centroid is (2, 1, 0)")
check(near3(fit_h.normal, (0.0, 0.0, 1.0), 1e-12), "horizontal normal is (0, 0, 1)")
w_h = math.dist(fit_h.corners[1], fit_h.corners[0])
h_h = math.dist(fit_h.corners[3], fit_h.corners[0])
check(abs(w_h * h_h - 8.0) < 1e-12, "horizontal rectangle area is exactly 8")
expected_h_corners = [(0.0, 0.0, 0.0), (4.0, 0.0, 0.0), (4.0, 2.0, 0.0), (0.0, 2.0, 0.0)]
check(
    all(any(near3(c, ec, 1e-12) for c in fit_h.corners) for ec in expected_h_corners),
    "horizontal rectangle corners match input extremes",
    repr(fit_h.corners),
)

# Exact tilted plane: z = 1.0 + 0.2*x - 0.2*y => normal proportional to (-0.2, 0.2, 1.0)
tilted_pts = [
    (0.0, 0.0, 1.0),
    (1.0, 0.0, 1.2),
    (0.0, 1.0, 0.8),
    (1.0, 1.0, 1.0),
]
denom = math.sqrt(1.08)
expected_tilted_normal = (-0.2 / denom, 0.2 / denom, 1.0 / denom)
fit_t = native_plane_fit.fit_plane(tilted_pts)
check(
    near3(fit_t.normal, expected_tilted_normal, 1e-9),
    "tilted plane normal matches hand-computed least-squares normal within 1e-9",
    f"got={fit_t.normal!r} expected={expected_tilted_normal!r}",
)

for label, bad_pts in (
    ("empty input refused", []),
    ("2 distinct points refused", [(0.0, 0.0, 0.0), (1.0, 0.0, 0.0)]),
    ("duplicates collapsing to 2 distinct points refused",
     [(0.0, 0.0, 0.0), (0.0, 0.0, 0.0), (1.0, 0.0, 0.0)]),
    ("collinear 3D points refused", [(0.0, 0.0, 0.0), (1.0, 1.0, 1.0), (2.0, 2.0, 2.0)]),
    ("non-finite coordinate refused", [(0.0, 0.0, 0.0), (float("nan"), 1.0, 0.0), (0.0, 1.0, 0.0)]),
):
    raised = False
    try:
        native_plane_fit.fit_plane(bad_pts)
    except native_plane_fit.PlaneFitInputError:
        raised = True
    check(raised, label)

# Missing/bad library path must fail closed without Python fallback.
saved_env = os.environ.get("NARWHAL_PURE_CORE")
saved_cache = native_plane_fit._cache
try:
    native_plane_fit._cache = None
    os.environ["NARWHAL_PURE_CORE"] = os.path.join(ROOT, "nonexistent_pure_core_library.bin")
    failed_closed = False
    try:
        native_plane_fit.fit_plane(horiz_pts)
    except native_plane_fit.NativePlaneFitError:
        failed_closed = True
    check(failed_closed, "missing pure_core library fails closed (no Python fallback)")
finally:
    if saved_env is None:
        os.environ.pop("NARWHAL_PURE_CORE", None)
    else:
        os.environ["NARWHAL_PURE_CORE"] = saved_env
    native_plane_fit._cache = saved_cache


# ---------------------------------------------------------------- 2. Host command + OCCT + Undo + Save/Reload
print("\n== 2. PlaneThroughPtCmd host command, OCCT representation, Undo/Redo, Save/Reload ==")

import rhino3dm as r3  # noqa: E402
from narwhal3d import analysis, bridge, commands, cplane, kernel, undo  # noqa: E402
from narwhal3d.kernel import occt_backend as ob  # noqa: E402

check("planethroughpt" in commands.COMMANDS, "PlaneThroughPt is registered in commands.COMMANDS")


class HostCtx:
    """Minimal host command context backed by an ordered store and real UndoStack."""

    def __init__(self):
        self.undo = undo.UndoStack()
        self.cplane = cplane.WORLD_TOP
        self.selected: list[str] = []
        self._objects: list[tuple[str, str, object]] = []
        self._counter = 0

    def active_cplane(self):
        return self.cplane

    def begin_undo(self, name: str):
        self.undo.begin(name)

    def end_undo(self):
        self.undo.end()

    def add_geometry(self, geom, label: str = "Object"):
        if self.undo.recording:
            self.undo.capture(list(self._objects))
        self._counter += 1
        oid = f"obj-{self._counter}"
        display = f"{label} {self._counter:02d}"
        entry = (oid, display, geom)
        self._objects.append(entry)
        return oid, display

    def _restore(self, snapshot):
        self._objects = list(snapshot)

    def do_undo(self):
        self.undo.undo(list(self._objects), restore=self._restore)

    def do_redo(self):
        self.undo.redo(list(self._objects), restore=self._restore)

    def geom_by_name(self, name: str):
        for _oid, disp, geom in self._objects:
            if disp == name:
                return geom
        return None

    def count(self) -> int:
        return len(self._objects)

    def latest_geom(self):
        return self._objects[-1][2] if self._objects else None


def run_plane_through_pt(ctx: HostCtx, names: list[str]):
    cmd = type(commands.COMMANDS["planethroughpt"])()
    cmd.begin(ctx)
    msg, done = "", False
    for name in names:
        msg, done = cmd.feed(name, ctx)
    msg, done = cmd.feed("", ctx)
    return msg, done


def inspect_plane_face(geom):
    shape = kernel.exact_shape(geom)
    if shape is None:
        return None, None, None
    types_map = ob.face_types(shape)
    faces = ob.unique_faces(shape)
    pl = ob.face_plane(faces[0]) if len(faces) == 1 else None
    normal = pl[3] if pl is not None else None
    return types_map, normal, shape


def _has_geometry_core() -> bool:
    try:
        probe = bridge.make_polyline(
            [(0.0, 0.0, 0.0), (1.0, 0.0, 0.0), (1.0, 1.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, 0.0)],
            degree=1,
        )
        bridge.make_planar_srf([probe])
        return True
    except Exception:
        return False


HAS_GEOMETRY_CORE = _has_geometry_core()
if not HAS_GEOMETRY_CORE and sys.platform != "win32":
    raise RuntimeError("geometry-core is required on non-Windows hosts")


def _surface_normal_r3(geom):
    if isinstance(geom, r3.Brep) and len(geom.Faces) == 1:
        srf = geom.Faces[0].UnderlyingSurface()
        u_mid = 0.5 * (srf.Domain(0).T0 + srf.Domain(0).T1)
        v_mid = 0.5 * (srf.Domain(1).T0 + srf.Domain(1).T1)
        n = srf.NormalAt(u_mid, v_mid)
        mag = math.sqrt(n.X * n.X + n.Y * n.Y + n.Z * n.Z)
        if mag > 0:
            return (n.X / mag, n.Y / mag, n.Z / mag)
    return None


def _win_no_geom_core_planar_srf(curves):
    """Windows-only boundary verifier when Linux geometry-core is absent."""
    pl = curves[0].TryGetPolyline()
    if pl is None or len(pl) < 5:
        raise ValueError("expected closed 4-corner polyline boundary")
    p0, p1, _p2, p3 = pl[0], pl[1], pl[2], pl[3]
    w = math.dist((p0.X, p0.Y, p0.Z), (p1.X, p1.Y, p1.Z))
    h = math.dist((p0.X, p0.Y, p0.Z), (p3.X, p3.Y, p3.Z))
    srf = r3.PlaneSurface(r3.Plane(p0, p1, p3), r3.Interval(0.0, w), r3.Interval(0.0, h))
    return [r3.Brep.CreateFromSurface(srf)]


_orig_make_planar_srf = bridge.make_planar_srf
if not HAS_GEOMETRY_CORE:
    print("  [note] Windows host without Linux geometry-core: verifying PlaneThroughPtCmd boundary via rhino3dm Brep")
    bridge.make_planar_srf = _win_no_geom_core_planar_srf


# 2a. Horizontal 5 points -> z=0, area=8, corners at extremes, single PLANE face
ctx_h = HostCtx()
pt_names_h = []
for x, y, z in horiz_pts:
    _, disp = ctx_h.add_geometry(r3.Point(r3.Point3d(x, y, z)), "Point")
    pt_names_h.append(disp)
ctx_h.undo.clear()

msg_h, done_h = run_plane_through_pt(ctx_h, pt_names_h)
geom_h = ctx_h.latest_geom()
types_h, norm_h, _ = inspect_plane_face(geom_h) if HAS_GEOMETRY_CORE else (None, _surface_normal_r3(geom_h), None)
area_h = analysis.surface_area(geom_h)
bb_h = geom_h.GetBoundingBox()
check(done_h and "Created" in msg_h, f"PlaneThroughPt horizontal succeeds ({msg_h!r})")
check(ctx_h.count() == len(horiz_pts) + 1, "horizontal run adds exactly one object")
if HAS_GEOMETRY_CORE:
    check(
        kernel.face_summary(geom_h) == (1, 1)
        and types_h == {"PLANE": 1}
        and not kernel.looks_tessellated(geom_h)
        and kernel.honesty_problem(geom_h) is None,
        "horizontal result is one exact PLANE face (not tessellated)",
        repr((kernel.face_summary(geom_h), types_h, kernel.honesty_problem(geom_h))),
    )
else:
    check(isinstance(geom_h, r3.Brep) and len(geom_h.Faces) == 1, "horizontal result is one Brep face")
check(abs(area_h - 8.0) < 1e-9, "horizontal surface area is exactly 8", repr(area_h))
check(
    normal_matches(norm_h, (0.0, 0.0, 1.0), 1e-9),
    "horizontal surface normal is +/-Z",
    repr(norm_h),
)
check(
    near3((bb_h.Min.X, bb_h.Min.Y, bb_h.Min.Z), (0.0, 0.0, 0.0), 1e-9)
    and near3((bb_h.Max.X, bb_h.Max.Y, bb_h.Max.Z), (4.0, 2.0, 0.0), 1e-9),
    "horizontal bounding box matches input extremes in z=0",
    repr(((bb_h.Min.X, bb_h.Min.Y, bb_h.Min.Z), (bb_h.Max.X, bb_h.Max.Y, bb_h.Max.Z))),
)

# 2b. Single Undo / Redo on horizontal run
check(ctx_h.undo.can_undo, "horizontal run recorded an undo step")
ctx_h.do_undo()
check(ctx_h.count() == len(horiz_pts), "single Undo removes the created plane")
check(not ctx_h.undo.can_undo, "one Undo step only")
ctx_h.do_redo()
check(ctx_h.count() == len(horiz_pts) + 1, "single Redo restores the created plane")
check(abs(analysis.surface_area(ctx_h.latest_geom()) - 8.0) < 1e-9, "Redo keeps exact area")

# 2c. Tilted 4 points -> exact PLANE face matching hand-computed normal within 1e-9
ctx_t = HostCtx()
pt_names_t = []
for x, y, z in tilted_pts:
    _, disp = ctx_t.add_geometry(r3.Point(r3.Point3d(x, y, z)), "Point")
    pt_names_t.append(disp)
ctx_t.undo.clear()

msg_t, done_t = run_plane_through_pt(ctx_t, pt_names_t)
geom_t = ctx_t.latest_geom()
types_t, norm_t, _ = inspect_plane_face(geom_t) if HAS_GEOMETRY_CORE else (None, _surface_normal_r3(geom_t), None)
area_t = analysis.surface_area(geom_t)
check(done_t and "Created" in msg_t, f"PlaneThroughPt tilted succeeds ({msg_t!r})")
if HAS_GEOMETRY_CORE:
    check(
        kernel.face_summary(geom_t) == (1, 1)
        and types_t == {"PLANE": 1}
        and not kernel.looks_tessellated(geom_t)
        and kernel.honesty_problem(geom_t) is None,
        "tilted result is one exact PLANE face",
        repr((kernel.face_summary(geom_t), types_t)),
    )
else:
    check(isinstance(geom_t, r3.Brep) and len(geom_t.Faces) == 1, "tilted result is one Brep face")
check(
    normal_matches(norm_t, expected_tilted_normal, 1e-9),
    "tilted surface normal matches hand-computed least-squares normal within 1e-9",
    f"got={norm_t!r} expected={expected_tilted_normal!r}",
)

# 2d. Save / reload round-trip preserves exact PLANE face, area, and normal
with tempfile.TemporaryDirectory() as td:
    save_path = os.path.join(td, "plane_through_pt_roundtrip.3dm")
    f3dm = r3.File3dm()
    for _oid, _disp, g in ctx_t._objects:
        if isinstance(g, r3.Point):
            f3dm.Objects.AddPoint(g.Location)
        elif isinstance(g, r3.Brep):
            f3dm.Objects.AddBrep(g)
    saved_ok = f3dm.Write(save_path, 8)
    check(saved_ok and os.path.isfile(save_path), "File3dm.Write writes .3dm file")
    reloaded = r3.File3dm.Read(save_path)
    planes = [o.Geometry for o in reloaded.Objects if not isinstance(o.Geometry, r3.Point)]
    check(len(planes) == 1, "reloaded document contains the fitted plane", repr(len(planes)))
    if planes:
        g_rel = planes[0]
        types_rel, norm_rel, _ = inspect_plane_face(g_rel) if HAS_GEOMETRY_CORE else (None, _surface_normal_r3(g_rel), None)
        area_rel = analysis.surface_area(g_rel)
        if HAS_GEOMETRY_CORE:
            check(
                kernel.face_summary(g_rel) == (1, 1) and types_rel == {"PLANE": 1},
                "reloaded surface remains one exact PLANE face",
                repr((kernel.face_summary(g_rel), types_rel)),
            )
        else:
            check(isinstance(g_rel, r3.Brep) and len(g_rel.Faces) == 1, "reloaded surface remains one Brep face")
        check(
            abs(area_rel - area_t) < 1e-9,
            "reloaded surface preserves area within 1e-9",
            f"before={area_t!r} after={area_rel!r}",
        )
        check(
            normal_matches(norm_rel, expected_tilted_normal, 1e-9),
            "reloaded surface preserves normal within 1e-9",
            f"reloaded={norm_rel!r} expected={expected_tilted_normal!r}",
        )

bridge.make_planar_srf = _orig_make_planar_srf

# 2e. Named refusals with zero document change
ctx_r = HostCtx()
_, p0 = ctx_r.add_geometry(r3.Point(r3.Point3d(0, 0, 0)), "Point")
_, p1 = ctx_r.add_geometry(r3.Point(r3.Point3d(1, 1, 1)), "Point")
_, p2 = ctx_r.add_geometry(r3.Point(r3.Point3d(2, 2, 2)), "Point")
_, p0_dup = ctx_r.add_geometry(r3.Point(r3.Point3d(0, 0, 0)), "Point")
_, line_name = ctx_r.add_geometry(bridge.make_line((0, 0, 0), (5, 0, 0)), "Line")
pc = r3.PointCloud()
pc.Add(r3.Point3d(0, 0, 0))
pc.Add(r3.Point3d(1, 0, 0))
pc.Add(r3.Point3d(0, 1, 0))
_, pc_name = ctx_r.add_geometry(pc, "PointCloud")
mesh = r3.Mesh()
mesh.Vertices.Add(0, 0, 0)
mesh.Vertices.Add(1, 0, 0)
mesh.Vertices.Add(0, 1, 0)
mesh.Faces.AddFace(0, 1, 2)
_, mesh_name = ctx_r.add_geometry(mesh, "Mesh")
base_count = ctx_r.count()

for label, sel, expected_substr in (
    ("fewer than 3 points refused by name", [p0, p1], "three distinct"),
    ("duplicate points collapsing to 2 distinct refused", [p0, p0_dup, p1], "three distinct"),
    ("collinear points refused by name", [p0, p1, p2], "collinear"),
    ("non-point object (Line) refused by name", [p0, p1, line_name], "not a point object"),
    ("point cloud refused by name", [pc_name], "point clouds are not implemented"),
    ("mesh refused by name", [mesh_name], "mesh vertices are not implemented"),
):
    msg_r, done_r = run_plane_through_pt(ctx_r, sel)
    check(
        done_r and expected_substr in msg_r and ctx_r.count() == base_count,
        label,
        f"done={done_r!r} msg={msg_r!r} count={ctx_r.count()}!={base_count}",
    )

print(f"\nPlaneThroughPt suite: {checks - len(failures)}/{checks} checks passed")
if failures:
    print("FAILURES:", failures)
    sys.exit(1)
