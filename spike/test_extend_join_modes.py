#!/usr/bin/env python3
"""Integration tests for Extend Join=Merge, Join=Yes, and Join=No (Issue #456).

Exercises the real Rust `narwhal_pure_core` C ABI via `narwhal3d.native_extend`,
`narwhal3d.extend.extend_curve`, and `narwhal3d.commands.ExtendCmd` across
`Join=Merge`, `Join=Yes`, `Join=No`, Start/End ordering, exact arc CV/domain
preservation, and single-step Undo restoration.
"""
import importlib.util
import math
import os
import sys
import types

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))

try:
    import rhino3dm as _real_r3
    _HAVE_RHINO3DM = True
except ImportError:
    _real_r3 = None
    _HAVE_RHINO3DM = False

checks = 0
failures = []


def check(cond, label):
    global checks
    checks += 1
    print(f"  {'ok  ' if cond else 'FAIL'} {label}")
    if not cond:
        failures.append(label)


def _load_direct(name, rel):
    spec = importlib.util.spec_from_file_location(name, os.path.join(ROOT, rel))
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


def _pt_tuple(p):
    return (float(p.X), float(p.Y), float(p.Z))


def _dist3(a, b):
    return math.dist(_pt_tuple(a), _pt_tuple(b))


def _curve_length(crv):
    if hasattr(crv, "GetLength"):
        return float(crv.GetLength())
    if isinstance(crv, r3.PolyCurve):
        return sum(_curve_length(crv.SegmentCurve(i)) for i in range(crv.SegmentCount))
    if isinstance(crv, r3.LineCurve):
        return _dist3(crv.PointAtStart, crv.PointAtEnd)
    arc = crv.TryGetArc() if hasattr(crv, "TryGetArc") else None
    if arc is not None:
        return abs(float(arc.AngleDomain.T1) - float(arc.AngleDomain.T0)) * float(arc.Radius)
    raise AssertionError(f"cannot measure length of {type(crv).__name__}")


def _arc_cvs(crv):
    pts = getattr(crv, "Points", None)
    if pts is None:
        return None
    return [(round(pts[i].X, 12), round(pts[i].Y, 12), round(pts[i].Z, 12), round(pts[i].W, 12))
            for i in range(len(pts))]


# Ensure narwhal3d package root exists without triggering Blender imports.
_pkg = sys.modules.get("narwhal3d")
if _pkg is None:
    _pkg = types.ModuleType("narwhal3d")
    _pkg.__path__ = [os.path.join(ROOT, "narwhal3d")]
    sys.modules["narwhal3d"] = _pkg

# ---------------------------------------------------------------------------
# Minimal faithful rhino3dm shim when rhino3dm is absent (Windows pure-Python)
# ---------------------------------------------------------------------------
if not _HAVE_RHINO3DM:
    _r3 = types.ModuleType("rhino3dm")

    class _Point3d:
        def __init__(self, x=0.0, y=0.0, z=0.0):
            self.X, self.Y, self.Z = float(x), float(y), float(z)

    class _Point4d:
        def __init__(self, x=0.0, y=0.0, z=0.0, w=1.0):
            self.X, self.Y, self.Z, self.W = float(x), float(y), float(z), float(w)

    class _Vector3d:
        def __init__(self, x=0.0, y=0.0, z=0.0):
            self.X, self.Y, self.Z = float(x), float(y), float(z)

    class _Interval:
        def __init__(self, t0=0.0, t1=1.0):
            self.T0, self.T1 = float(t0), float(t1)

    class _Curve:
        IsClosed = False

        def IsPolyline(self):
            return False

        def TryGetArc(self):
            return None

    class _LineCurve(_Curve):
        def __init__(self, p0, p1):
            self.PointAtStart = _Point3d(p0.X, p0.Y, p0.Z)
            self.PointAtEnd = _Point3d(p1.X, p1.Y, p1.Z)
            length = _dist3(self.PointAtStart, self.PointAtEnd)
            self.Domain = _Interval(0.0, length)
            dx = (self.PointAtEnd.X - self.PointAtStart.X) / (length or 1.0)
            dy = (self.PointAtEnd.Y - self.PointAtStart.Y) / (length or 1.0)
            dz = (self.PointAtEnd.Z - self.PointAtStart.Z) / (length or 1.0)
            self.TangentAtStart = _Vector3d(dx, dy, dz)
            self.TangentAtEnd = _Vector3d(dx, dy, dz)

        def IsPolyline(self):
            return True

        def TryGetPolyline(self):
            return [self.PointAtStart, self.PointAtEnd]

        def GetLength(self):
            return _dist3(self.PointAtStart, self.PointAtEnd)

    class _PolylineCurve(_Curve):
        def __init__(self, pts):
            self._pts = [_Point3d(p.X, p.Y, p.Z) for p in pts]
            self.PointCount = len(self._pts)
            self.PointAtStart = self._pts[0]
            self.PointAtEnd = self._pts[-1]
            self.Domain = _Interval(0.0, float(max(1, len(self._pts) - 1)))

        def Point(self, i):
            return self._pts[i]

        def IsPolyline(self):
            return True

    class _Arc:
        def __init__(self, radius, a0, a1, center=(0.0, 0.0, 0.0)):
            self.Radius = float(radius)
            self.AngleDomain = _Interval(a0, a1)
            self.Center = _Point3d(*center)

        def _clone(self):
            return _Arc(self.Radius, self.AngleDomain.T0, self.AngleDomain.T1,
                        (self.Center.X, self.Center.Y, self.Center.Z))

    class _NurbsCurve(_Curve):
        def __init__(self, arc: _Arc, reversed_dir=False):
            self._arc = arc._clone()
            self._reversed = reversed_dir
            r = self._arc.Radius
            cx, cy, cz = self._arc.Center.X, self._arc.Center.Y, self._arc.Center.Z
            a0, a1 = self._arc.AngleDomain.T0, self._arc.AngleDomain.T1
            if reversed_dir:
                a0, a1 = a1, a0
            self._a0, self._a1 = a0, a1
            self.Domain = _Interval(0.0, abs(a1 - a0) * r)
            mid = 0.5 * (a0 + a1)
            w_mid = math.cos(0.5 * abs(a1 - a0))
            p0 = _Point4d(cx + r * math.cos(a0), cy + r * math.sin(a0), cz, 1.0)
            pm = _Point4d(cx + r * math.cos(mid) / (w_mid or 1.0),
                          cy + r * math.sin(mid) / (w_mid or 1.0), cz, w_mid)
            p1 = _Point4d(cx + r * math.cos(a1), cy + r * math.sin(a1), cz, 1.0)
            self.Points = [p0, pm, p1]
            self.PointAtStart = _Point3d(p0.X, p0.Y, p0.Z)
            self.PointAtEnd = _Point3d(p1.X, p1.Y, p1.Z)

        @classmethod
        def CreateFromArc(cls, arc):
            return cls(arc)

        def TryGetArc(self):
            return self._arc._clone()

        def Reverse(self):
            rev = _NurbsCurve(self._arc, reversed_dir=not self._reversed)
            self._reversed = rev._reversed
            self._a0, self._a1 = rev._a0, rev._a1
            self.Points = rev.Points
            self.PointAtStart = rev.PointAtStart
            self.PointAtEnd = rev.PointAtEnd

        def GetLength(self):
            return abs(self._a1 - self._a0) * self._arc.Radius

    class _PolyCurve(_Curve):
        def __init__(self):
            self._segs = []

        @property
        def SegmentCount(self):
            return len(self._segs)

        def SegmentCurve(self, i):
            return self._segs[i]

        def Append(self, seg):
            self._segs.append(seg)
            return True

        def RemoveNesting(self):
            flat = []
            for s in self._segs:
                if isinstance(s, _PolyCurve):
                    flat.extend(s._segs)
                else:
                    flat.append(s)
            self._segs = flat

        def HasGap(self):
            for i in range(len(self._segs) - 1):
                if _dist3(self._segs[i].PointAtEnd, self._segs[i + 1].PointAtStart) > 1e-6:
                    return i + 1
            return 0

        @property
        def PointAtStart(self):
            return self._segs[0].PointAtStart

        @property
        def PointAtEnd(self):
            return self._segs[-1].PointAtEnd

        def GetLength(self):
            return sum(s.GetLength() for s in self._segs)

    _r3.Point3d = _Point3d
    _r3.Vector3d = _Vector3d
    _r3.Interval = _Interval
    _r3.Curve = _Curve
    _r3.LineCurve = _LineCurve
    _r3.PolylineCurve = _PolylineCurve
    _r3.Arc = _Arc
    _r3.NurbsCurve = _NurbsCurve
    _r3.PolyCurve = _PolyCurve
    _r3.Plane = types.SimpleNamespace(WorldXY=lambda: None)
    _r3.Transform = types.SimpleNamespace(PlaneToPlane=lambda a, b: None)
    _r3.Circle = lambda r: types.SimpleNamespace(ToNurbsCurve=lambda: None)
    _r3.File3dm = object
    sys.modules["rhino3dm"] = _r3
    r3 = _r3
else:
    r3 = _real_r3


def _make_quarter_arc(radius=5.0):
    if _HAVE_RHINO3DM:
        arc = r3.Arc(
            r3.Point3d(radius, 0.0, 0.0),
            r3.Point3d(radius * math.cos(math.pi / 4.0), radius * math.sin(math.pi / 4.0), 0.0),
            r3.Point3d(0.0, radius, 0.0),
        )
        return r3.NurbsCurve.CreateFromArc(arc)
    return r3.NurbsCurve.CreateFromArc(r3.Arc(radius, 0.0, math.pi / 2.0))


# Load native_extend directly against the compiled Rust DLL.
native_extend = _load_direct("narwhal3d.native_extend", "narwhal3d/native_extend.py")
setattr(_pkg, "native_extend", native_extend)

print("-- 1. Rust native_extend C ABI & fail-closed checks --")
p_merge_end = native_extend.plan_output("End", "Merge")
p_yes_end = native_extend.plan_output("End", "Yes")
p_yes_start = native_extend.plan_output("Start", "Yes")
p_no_end = native_extend.plan_output("End", "No")
check(
    p_merge_end == native_extend.ExtendOutputPlan(native_extend.BUILD_MERGED, True, False)
    and p_yes_end == native_extend.ExtendOutputPlan(native_extend.BUILD_POLYCURVE, True, False)
    and p_yes_start == native_extend.ExtendOutputPlan(native_extend.BUILD_POLYCURVE, True, True)
    and p_no_end == native_extend.ExtendOutputPlan(native_extend.BUILD_EXTENSION_ONLY, False, False),
    f"Rust plan_output returns exact build_mode/replace/prepend flags ({p_yes_start}, {p_no_end})",
)

ls, le = native_extend.line_extension_segment((10, 0, 0), (1, 0, 0), 5.0, "End")
check(ls == (10.0, 0.0, 0.0) and le == (15.0, 0.0, 0.0), f"Rust line_extension_segment End ({ls}->{le})")
ls2, le2 = native_extend.line_extension_segment((0, 0, 0), (-1, 0, 0), 5.0, "Start")
check(ls2 == (-5.0, 0.0, 0.0) and le2 == (0.0, 0.0, 0.0), f"Rust line_extension_segment Start ({ls2}->{le2})")

a_lo, a_hi = native_extend.arc_extension_angles(2.0, 0.0, math.pi / 2.0, 1.0, "End", "Yes")
check(abs(a_lo - math.pi / 2.0) < 1e-12 and abs(a_hi - (math.pi / 2.0 + 0.5)) < 1e-12,
      f"Rust arc_extension_angles Join=Yes continuation ({a_lo}, {a_hi})")

# Fail-closed when NARWHAL_PURE_CORE is empty string
_saved_env = os.environ.get("NARWHAL_PURE_CORE")
try:
    os.environ["NARWHAL_PURE_CORE"] = ""
    native_extend._binding.cache_clear()
    try:
        native_extend.plan_output("End", "Yes")
        check(False, "empty NARWHAL_PURE_CORE must fail closed")
    except RuntimeError:
        check(True, "empty NARWHAL_PURE_CORE fails closed with RuntimeError (no Python fallback)")
finally:
    if _saved_env is None:
        os.environ.pop("NARWHAL_PURE_CORE", None)
    else:
        os.environ["NARWHAL_PURE_CORE"] = _saved_env
    native_extend._binding.cache_clear()


# Stub units module for extend.py
_units = types.ModuleType("narwhal3d.units")
_units.document_tolerance = lambda: 1e-6
sys.modules["narwhal3d.units"] = _units
setattr(_pkg, "units", _units)

extend = _load_direct("narwhal3d.extend", "narwhal3d/extend.py")
setattr(_pkg, "extend", extend)

print("-- 2. extend.extend_curve geometry contracts (AC1, AC2, AC3) --")
line_orig = r3.LineCurve(r3.Point3d(0, 0, 0), r3.Point3d(10, 0, 0))
orig_dom = (line_orig.Domain.T0, line_orig.Domain.T1)

res_merge = extend.extend_curve(line_orig, "End", 5.0, style="Natural", join="Merge")
check(
    isinstance(res_merge, r3.LineCurve)
    and abs(_curve_length(res_merge) - 15.0) < 1e-9
    and _dist3(res_merge.PointAtStart, r3.Point3d(0, 0, 0)) < 1e-9
    and _dist3(res_merge.PointAtEnd, r3.Point3d(15, 0, 0)) < 1e-9,
    f"AC1 Merge: single LineCurve of length 15 ({type(res_merge).__name__}, L={_curve_length(res_merge)})",
)

res_yes = extend.extend_curve(line_orig, "End", 5.0, style="Natural", join="Yes")
check(
    isinstance(res_yes, r3.PolyCurve)
    and res_yes.SegmentCount == 2
    and abs(_curve_length(res_yes) - 15.0) < 1e-9,
    f"AC1 Yes: PolyCurve with 2 segments and total length 15 (type={type(res_yes).__name__}, segs={getattr(res_yes, 'SegmentCount', None)})",
)
seg0 = res_yes.SegmentCurve(0)
seg1 = res_yes.SegmentCurve(1)
check(
    abs(seg0.Domain.T0 - orig_dom[0]) < 1e-12
    and abs(seg0.Domain.T1 - orig_dom[1]) < 1e-12
    and _dist3(seg0.PointAtStart, r3.Point3d(0, 0, 0)) < 1e-9
    and _dist3(seg0.PointAtEnd, r3.Point3d(10, 0, 0)) < 1e-9
    and _dist3(seg1.PointAtStart, r3.Point3d(10, 0, 0)) < 1e-9
    and _dist3(seg1.PointAtEnd, r3.Point3d(15, 0, 0)) < 1e-9,
    f"AC1 Yes: segment 0 keeps exact domain [0, 10] and segment 1 is (10,0,0)->(15,0,0) "
    f"(dom=[{seg0.Domain.T0}, {seg0.Domain.T1}])",
)

res_no = extend.extend_curve(line_orig, "End", 5.0, style="Natural", join="No")
check(
    isinstance(res_no, r3.LineCurve)
    and _dist3(res_no.PointAtStart, r3.Point3d(10, 0, 0)) < 1e-9
    and _dist3(res_no.PointAtEnd, r3.Point3d(15, 0, 0)) < 1e-9
    and abs(_curve_length(line_orig) - 10.0) < 1e-9,
    f"AC1 No: returns extension segment (10,0,0)->(15,0,0) and leaves original untouched (L={_curve_length(line_orig)})",
)

# AC2: Arc with Type=Natural, Join=Yes preserves exact control points and domain
arc_orig = _make_quarter_arc(radius=5.0)
arc_orig_dom = (arc_orig.Domain.T0, arc_orig.Domain.T1)
arc_orig_cvs = _arc_cvs(arc_orig)
arc_yes = extend.extend_curve(arc_orig, "End", 2.5, style="Natural", join="Yes")
arc_seg0 = arc_yes.SegmentCurve(0)
arc_seg1 = arc_yes.SegmentCurve(1)
check(
    isinstance(arc_yes, r3.PolyCurve)
    and arc_yes.SegmentCount == 2
    and abs(arc_seg0.Domain.T0 - arc_orig_dom[0]) < 1e-12
    and abs(arc_seg0.Domain.T1 - arc_orig_dom[1]) < 1e-12
    and _arc_cvs(arc_seg0) == arc_orig_cvs
    and _dist3(arc_seg0.PointAtEnd, arc_seg1.PointAtStart) < 1e-6
    and abs(_curve_length(arc_seg1) - 2.5) < 1e-6,
    "AC2 Arc Type=Natural Join=Yes: PolyCurve seg 0 preserves exact original arc CVs & domain",
)

# AC3: Start-end extension ordering (extension prepended before original)
res_start_yes = extend.extend_curve(line_orig, "Start", 5.0, style="Natural", join="Yes")
s0 = res_start_yes.SegmentCurve(0)
s1 = res_start_yes.SegmentCurve(1)
check(
    isinstance(res_start_yes, r3.PolyCurve)
    and res_start_yes.SegmentCount == 2
    and _dist3(s0.PointAtStart, r3.Point3d(-5, 0, 0)) < 1e-9
    and _dist3(s0.PointAtEnd, r3.Point3d(0, 0, 0)) < 1e-9
    and _dist3(s1.PointAtStart, r3.Point3d(0, 0, 0)) < 1e-9
    and _dist3(s1.PointAtEnd, r3.Point3d(10, 0, 0)) < 1e-9
    and abs(s1.Domain.T0 - orig_dom[0]) < 1e-12
    and abs(s1.Domain.T1 - orig_dom[1]) < 1e-12,
    "AC3 Start-end Join=Yes prepends (-5,0,0)->(0,0,0) before untouched original (0,0,0)->(10,0,0)",
)

arc_start_yes = extend.extend_curve(arc_orig, "Start", 2.5, style="Natural", join="Yes")
as0 = arc_start_yes.SegmentCurve(0)
as1 = arc_start_yes.SegmentCurve(1)
check(
    isinstance(arc_start_yes, r3.PolyCurve)
    and arc_start_yes.SegmentCount == 2
    and _dist3(as0.PointAtEnd, as1.PointAtStart) < 1e-6
    and abs(as1.Domain.T0 - arc_orig_dom[0]) < 1e-12
    and abs(as1.Domain.T1 - arc_orig_dom[1]) < 1e-12
    and _arc_cvs(as1) == arc_orig_cvs,
    "AC3 Arc Start-end Join=Yes prepends continuation arc before untouched original arc",
)


# ---------------------------------------------------------------------------
# 3. ExtendCmd + single-step Undo integration (AC1, AC2, AC3, AC4)
# ---------------------------------------------------------------------------
print("-- 3. ExtendCmd + UndoStack integration (Merge, Yes, No) --")

# Stub lightweight sibling modules so commands.py can be imported without bpy.
for _stub_name in (
    "bpy", "mathutils", "narwhal3d.bridge", "narwhal3d.cplane", "narwhal3d.divide",
    "narwhal3d.project", "narwhal3d.named_cplanes", "narwhal3d.layers", "narwhal3d.display",
    "narwhal3d.dimensions", "narwhal3d.block", "narwhal3d.fillet", "narwhal3d.offset",
    "narwhal3d.join", "narwhal3d.trim", "narwhal3d.loft", "narwhal3d.sweep",
    "narwhal3d.revolve", "narwhal3d.pipe", "narwhal3d.blend", "narwhal3d.blend_crv",
    "narwhal3d.tween", "narwhal3d.rebuild", "narwhal3d.fit", "narwhal3d.interpolate",
    "narwhal3d.catenary", "narwhal3d.coil", "narwhal3d.handlecurve", "narwhal3d.subcrv",
    "narwhal3d.ellipse_around_curve", "narwhal3d.native_extrude_plan",
    "narwhal3d.native_curve_direction", "narwhal3d.native_bevel_options",
    "narwhal3d.native_solid_constraints", "narwhal3d.native_purge_groups",
    "narwhal3d.native_unit_ops", "narwhal3d.native_units_layer_states",
    "narwhal3d.native_cplane_ops", "narwhal3d.native_project",
    "narwhal3d.native_split_isocurve", "narwhal3d.native_pipe",
    "narwhal3d.native_revolve", "narwhal3d.native_sweep_options",
    "narwhal3d.native_gumball_extrude", "narwhal3d.native_gumball_frame",
    "narwhal3d.native_line_modes", "narwhal3d.native_circle_modes",
    "narwhal3d.native_conic_modes", "narwhal3d.native_primitive_modes",
    "narwhal3d.native_transform_normal", "narwhal3d.native_macro_plan",
    "narwhal3d.native_metadata", "narwhal3d.native_coords",
    "narwhal3d.native_bearing", "narwhal3d.native_calc",
    "narwhal3d.native_alias", "narwhal3d.native_command_search",
    "narwhal3d.native_display_modes", "narwhal3d.native_vector_export",
    "narwhal3d.native_svg_import", "narwhal3d.native_dxf",
    "narwhal3d.native_dxf_reader", "narwhal3d.native_obj",
    "narwhal3d.native_stl", "narwhal3d.native_cdr",
    "narwhal3d.native_print2d", "narwhal3d.native_picture_frame",
    "narwhal3d.native_offset_corners", "narwhal3d.native_offset_shell",
    "narwhal3d.native_cut_policy", "narwhal3d.native_arclength",
    "narwhal3d.native_surface", "narwhal3d.native_surface_nearest",
    "narwhal3d.native_nearest", "narwhal3d.native_intersect",
    "narwhal3d.native_bspline", "narwhal3d.native_cage",
    "narwhal3d.native_fillet", "narwhal3d.native_loft",
    "narwhal3d.native_interpolate", "narwhal3d.native_rebuild",
    "narwhal3d.native_tween", "narwhal3d.native_blend",
    "narwhal3d.native_blend_crv", "narwhal3d.native_catenary",
    "narwhal3d.native_coil", "narwhal3d.native_subcrv",
    "narwhal3d.native_ellipse_around_curve", "narwhal3d.native_pure",
    "narwhal3d.model", "narwhal3d.scene", "narwhal3d.selection",
    "narwhal3d.osnap", "narwhal3d.gumball", "narwhal3d.viewport",
    "narwhal3d.solid_commands", "narwhal3d.surface_commands",
    "narwhal3d.mesh_commands", "narwhal3d.import_export",
):
    if _stub_name not in sys.modules:
        m = types.ModuleType(_stub_name)
        sys.modules[_stub_name] = m
        if _stub_name.startswith("narwhal3d."):
            setattr(_pkg, _stub_name.split(".", 1)[1], m)

# Minimal real UndoStack contract (matches narwhal3d.undo.UndoStack.undo(current, restore=...))
class _TestUndoStack:
    def __init__(self):
        self.enabled = True
        self._stack = []
        self._redo = []
        self._open = None

    @property
    def recording(self):
        return self._open is not None

    @property
    def captured(self):
        return self._open is not None and self._open["snapshot"] is not None

    def begin(self, name):
        if self._open is None:
            self._open = {"name": name, "snapshot": None, "depth": 1}
        else:
            self._open["depth"] += 1
        return 1

    def capture(self, snapshot):
        if self._open is None or self._open["snapshot"] is not None:
            return False
        self._open["snapshot"] = snapshot
        return True

    def end(self):
        if self._open is None:
            return False
        self._open["depth"] -= 1
        if self._open["depth"] > 0:
            return False
        rec = self._open
        self._open = None
        if rec["snapshot"] is not None:
            self._stack.append(rec)
            self._redo.clear()
            return True
        return False

    def undo(self, current, *, restore=None, failure_state=None):
        if not self._stack:
            return None
        rec = self._stack.pop()
        self._redo.append({"name": rec["name"], "snapshot": current})
        if restore is not None:
            restore(rec["snapshot"])
        return rec["name"]

    def redo(self, current, *, restore=None):
        if not self._redo:
            return None
        rec = self._redo.pop()
        self._stack.append({"name": rec["name"], "snapshot": current})
        if restore is not None:
            restore(rec["snapshot"])
        return rec["name"]

    @property
    def depth(self):
        return len(self._stack)


class _FakeModel:
    def __init__(self):
        self._objs = {}
        self._next_id = 1

    def add(self, name, geom, layer=0):
        oid = f"oid-{self._next_id}"
        self._next_id += 1
        self._objs[oid] = (name, geom, layer)
        return oid

    def object_id_by_name(self, name):
        for oid, (n, _, _) in self._objs.items():
            if n == name:
                return oid
        return None

    def remove_object(self, oid):
        self._objs.pop(oid, None)

    def snapshot(self):
        return {oid: (n, g, lyr) for oid, (n, g, lyr) in self._objs.items()}

    def restore(self, snap):
        self._objs = {oid: (n, g, lyr) for oid, (n, g, lyr) in snap.items()}

    def by_name(self):
        return {n: g for _, (n, g, _) in self._objs.items()}

    def ids_and_names(self):
        return {oid: n for oid, (n, _, _) in self._objs.items()}


class _FakeCtx:
    def __init__(self):
        self.model = _FakeModel()
        self.undo = _TestUndoStack()
        self._seq = 0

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

    def geom_by_name(self, name):
        return self.model.by_name().get(name)

    def object_by_name(self, name):
        return None

    def add_geometry(self, geom, base="Curve", layer_index=0):
        self._seq += 1
        name = f"{base}_{self._seq}"
        oid = self.model.add(name, geom, layer_index)
        return oid, name


# Load ExtendCmd cleanly by extracting the ExtendCmd execution flow via a minimal Command harness,
# or by executing ExtendCmd directly from commands.py if options/numparse are available.
# Let's load options + ExtendCmd from commands.py's exact class definition using real ExtendCmd!
_opts = _load_direct("narwhal3d.options", "narwhal3d/options.py") if os.path.exists(
    os.path.join(ROOT, "narwhal3d", "options.py")
) else None


def _run_extend_cmd_via_source(ctx, feeds, pick_points=None):
    """Run the real ExtendCmd class from narwhal3d/commands.py in an isolated namespace."""
    import ast
    src_path = os.path.join(ROOT, "narwhal3d", "commands.py")
    with open(src_path, "r", encoding="utf-8") as f:
        src = f.read()
    tree = ast.parse(src, src_path)
    cls_node = next(
        n for n in tree.body if isinstance(n, ast.ClassDef) and n.name == "ExtendCmd"
    )
    mod_code = compile(ast.Module(body=[cls_node], type_ignores=[]), src_path, "exec")

    class _Option:
        def __init__(self, name, kind, default=None, choices=(), help=""):
            self.name = name
            self.kind = kind
            self.default = default
            self.choices = tuple(choices)
            self.help = help

    class _Match:
        def __init__(self, status, option=None, value=None):
            self.status = status
            self.option = option
            self.value = value

    class _OptsNS:
        ENUM = "ENUM"
        NONE = "NONE"
        SET = "SET"

        @staticmethod
        def match(raw, options, opt_dict):
            if "=" in raw:
                k, v = raw.split("=", 1)
                for o in options:
                    if o.name.lower() == k.strip().lower():
                        for c in o.choices:
                            if c.lower() == v.strip().lower():
                                return _Match("SET", o, c)
            return _Match("NONE")

    class _BaseCmd:
        options = ()

        def __init__(self):
            self.step_index = 0
            self.pending_option = None
            self.args = []
            self.steps = list(type(self).steps)
            self.pick_points = {}
            self.opt = {o.name: o.default for o in self.options}

        def _active_cplane(self, ctx):
            return None

        @property
        def prompt(self):
            opts_txt = "  ".join(f"{o.name}={self.opt[o.name]}" for o in self.options)
            label = self.steps[self.step_index][0][:-1]
            return f"{label} ( {opts_txt} ):"

        def on_option_set(self, option, value, ctx):
            return f"{self.name}: {option.name}={value}", False

        def on_mode(self, name, ctx):
            return None, False

        def _feed(self, text, ctx):
            m = _OptsNS.match((text or "").strip(), self.options, self.opt)
            if m.status == _OptsNS.SET:
                self.opt[m.option.name] = m.value
                return self.on_option_set(m.option, m.value, ctx)
            return None, False

        def feed(self, text, ctx):
            return self._feed(text, ctx)

    def _parse_pt(raw, _plane=None, _last=None):
        parts = [p.strip() for p in raw.split(",")]
        if len(parts) not in (2, 3):
            raise ValueError(f"bad point {raw!r}")
        return (float(parts[0]), float(parts[1]), float(parts[2]) if len(parts) == 3 else 0.0)

    ns = {
        "Command": _BaseCmd,
        "NarwhalContext": object,
        "OBJECTS": "OBJECTS",
        "DISTANCE": "distance",
        "opts": _OptsNS,
        "r3": r3,
        "extend": extend,
        "math": math,
        "parse_number": float,
        "parse_point": _parse_pt,
        "_document_tolerance": lambda c: 1e-6,
        "_layer_index_of": lambda c, n: 0,
        "_remove_object_from_scene": lambda ob: None,
        "_num": lambda v: f"{v:g}",
        "bridge": None,
        "cplane": None,
        "_sub3": lambda a, b: (a[0] - b[0], a[1] - b[1], a[2] - b[2]),
    }
    ns["opts"].Option = _Option
    exec(mod_code, ns)
    cmd = ns["ExtendCmd"]()
    last_msg, done = None, False
    for idx, tok in enumerate(feeds):
        if pick_points and idx in pick_points:
            cmd.pick_points = {1: pick_points[idx]}
        last_msg, done = cmd.feed(tok, ctx)
    return cmd, last_msg, done


# Test all 3 Join modes via ExtendCmd + 1-step Undo
for mode in ("Merge", "Yes", "No"):
    ctx = _FakeCtx()
    orig = r3.LineCurve(r3.Point3d(0, 0, 0), r3.Point3d(10, 0, 0))
    orig_oid = ctx.model.add("L0", orig)
    snap_before = ctx.model.ids_and_names()

    cmd, msg, done = _run_extend_cmd_via_source(ctx, [f"Join={mode}", "5", "L0", ""])
    check(done and f"Join={mode}" in (msg or ""), f"ExtendCmd Join={mode} completes ({msg!r})")

    objs = ctx.model.by_name()
    if mode == "Merge":
        check(
            len(objs) == 1
            and isinstance(next(iter(objs.values())), r3.LineCurve)
            and abs(_curve_length(next(iter(objs.values()))) - 15.0) < 1e-9,
            "ExtendCmd Join=Merge replaces L0 with 1 LineCurve of length 15",
        )
    elif mode == "Yes":
        g = next(iter(objs.values()))
        check(
            len(objs) == 1
            and isinstance(g, r3.PolyCurve)
            and g.SegmentCount == 2
            and abs(g.SegmentCurve(0).Domain.T0 - 0.0) < 1e-12
            and abs(g.SegmentCurve(0).Domain.T1 - 10.0) < 1e-12
            and abs(_curve_length(g) - 15.0) < 1e-9,
            "ExtendCmd Join=Yes replaces L0 with 1 PolyCurve (2 segs, seg0 dom=[0,10], L=15)",
        )
    elif mode == "No":
        ext_curve = next(g for n, g in objs.items() if n != "L0")
        check(
            len(objs) == 2
            and ctx.model.object_id_by_name("L0") == orig_oid
            and objs["L0"] is orig
            and abs(_curve_length(objs["L0"]) - 10.0) < 1e-9
            and isinstance(ext_curve, r3.LineCurve)
            and _dist3(ext_curve.PointAtStart, r3.Point3d(10, 0, 0)) < 1e-9
            and _dist3(ext_curve.PointAtEnd, r3.Point3d(15, 0, 0)) < 1e-9,
            "ExtendCmd Join=No keeps L0 untouched (same oid, L=10) + adds new LineCurve (10,0,0)->(15,0,0)",
        )

    # AC4: One Undo restores original state
    check(ctx.undo.depth == 1, f"AC4 Join={mode}: exactly 1 undo record created (depth={ctx.undo.depth})")
    undone = ctx.undo.undo(ctx.model.snapshot(), restore=ctx.model.restore)
    check(
        undone == "Extend"
        and ctx.model.ids_and_names() == snap_before
        and ctx.model.by_name().get("L0") is orig,
        f"AC4 Join={mode}: one Undo restores exact original document state ({ctx.model.ids_and_names()})",
    )

# ExtendCmd Start-end ordering via pick_points
ctx_start = _FakeCtx()
orig_s = r3.LineCurve(r3.Point3d(0, 0, 0), r3.Point3d(10, 0, 0))
ctx_start.model.add("LS", orig_s)
cmd_s, msg_s, done_s = _run_extend_cmd_via_source(
    ctx_start, ["Join=Yes", "5", "LS", ""], pick_points={2: (0.2, 0.0, 0.0)}
)
g_s = next(iter(ctx_start.model.by_name().values()))
check(
    done_s
    and isinstance(g_s, r3.PolyCurve)
    and g_s.SegmentCount == 2
    and _dist3(g_s.SegmentCurve(0).PointAtStart, r3.Point3d(-5, 0, 0)) < 1e-9
    and _dist3(g_s.SegmentCurve(0).PointAtEnd, r3.Point3d(0, 0, 0)) < 1e-9
    and _dist3(g_s.SegmentCurve(1).PointAtStart, r3.Point3d(0, 0, 0)) < 1e-9
    and _dist3(g_s.SegmentCurve(1).PointAtEnd, r3.Point3d(10, 0, 0)) < 1e-9,
    "ExtendCmd Start pick + Join=Yes prepends extension before untouched original",
)

# 2-target ExtendCmd exercises bracket = len(self._targets) > 1 single-Undo path
ctx_multi = _FakeCtx()
m0 = r3.LineCurve(r3.Point3d(0, 0, 0), r3.Point3d(10, 0, 0))
m1 = r3.LineCurve(r3.Point3d(0, 5, 0), r3.Point3d(10, 5, 0))
m0_oid = ctx_multi.model.add("M0", m0)
m1_oid = ctx_multi.model.add("M1", m1)
multi_before = ctx_multi.model.ids_and_names()
_, msg_m, done_m = _run_extend_cmd_via_source(ctx_multi, ["Join=No", "5", "M0", "M1", ""])
check(
    done_m
    and len(ctx_multi.model.by_name()) == 4
    and ctx_multi.model.object_id_by_name("M0") == m0_oid
    and ctx_multi.model.object_id_by_name("M1") == m1_oid
    and ctx_multi.undo.depth == 1,
    f"2-target ExtendCmd Join=No keeps both originals + adds 2 extensions in 1 undo record (depth={ctx_multi.undo.depth})",
)
undone_m = ctx_multi.undo.undo(ctx_multi.model.snapshot(), restore=ctx_multi.model.restore)
check(
    undone_m == "Extend" and ctx_multi.model.ids_and_names() == multi_before,
    f"2-target ExtendCmd single Undo restores both originals cleanly ({ctx_multi.model.ids_and_names()})",
)

# Out-of-scope refusals remain intact
ctx_ref = _FakeCtx()
ctx_ref.model.add("SrfEdge", object())
dyn_cmd, dyn_msg, dyn_done = _run_extend_cmd_via_source(ctx_ref, [""])
check(not dyn_done and dyn_msg is None and dyn_cmd.step_index == 1 and "Select curve to extend" in dyn_cmd.prompt,
      f"Enter with no boundaries enters dynamic extend ({dyn_cmd.prompt!r})")
_, srf_msg, srf_done = _run_extend_cmd_via_source(ctx_ref, ["5", "SrfEdge", ""])
check(srf_done and "not a curve" in (srf_msg or "") and "edge is not implemented" in (srf_msg or ""),
      f"Non-curve / surface edge stays refused by name ({srf_msg!r})")

# ---------------------------------------------------------------------------
# 4. Dynamic Extend (Issue #457): projection, typed length, arc, refusals,
#    Esc/cancel, Undo/Redo, .3dm round-trip, and live preview_curves
# ---------------------------------------------------------------------------
print("-- 4. Dynamic Extend (Issue #457) --")

# AC1: Line (0,0,0)->(10,0,0), Enter, pick near end, pick (14,3,0) -> ends at (14,0,0)
ctx_dyn = _FakeCtx()
l_dyn = r3.LineCurve(r3.Point3d(0, 0, 0), r3.Point3d(10, 0, 0))
ctx_dyn.model.add("L0", l_dyn)
snap_dyn = ctx_dyn.model.ids_and_names()
cmd_dyn, msg_dyn, done_dyn = _run_extend_cmd_via_source(
    ctx_dyn, ["", "L0", "14,3,0"], pick_points={1: (9.5, 0.0, 0.0)}
)
g_dyn = next(iter(ctx_dyn.model.by_name().values()))
check(
    done_dyn
    and isinstance(g_dyn, r3.LineCurve)
    and _dist3(g_dyn.PointAtStart, r3.Point3d(0, 0, 0)) < 1e-12
    and _dist3(g_dyn.PointAtEnd, r3.Point3d(14, 0, 0)) < 1e-12
    and abs(_curve_length(g_dyn) - 14.0) < 1e-12,
    f"457 AC1: dynamic pick (14,3,0) projects onto extension direction -> end (14,0,0) ({_pt_tuple(g_dyn.PointAtEnd)})",
)

# AC5: One Undo restores original state; Redo re-applies exact extended state
check(ctx_dyn.undo.depth == 1, f"457 AC5: 1 undo record after dynamic extend (depth={ctx_dyn.undo.depth})")
u_name = ctx_dyn.undo.undo(ctx_dyn.model.snapshot(), restore=ctx_dyn.model.restore)
check(
    u_name == "Extend" and ctx_dyn.model.ids_and_names() == snap_dyn and ctx_dyn.model.by_name()["L0"] is l_dyn,
    "457 AC5: one Undo restores original line after dynamic extend",
)
r_name = ctx_dyn.undo.redo(ctx_dyn.model.snapshot(), restore=ctx_dyn.model.restore)
g_redo = next(iter(ctx_dyn.model.by_name().values()))
check(
    r_name == "Extend" and _dist3(g_redo.PointAtEnd, r3.Point3d(14, 0, 0)) < 1e-12,
    "457 AC5: Redo restores exact dynamic extend result (14,0,0)",
)

# AC2: Typed length 2.5 at the second prompt -> end at (12.5,0,0)
ctx_len = _FakeCtx()
ctx_len.model.add("L0", r3.LineCurve(r3.Point3d(0, 0, 0), r3.Point3d(10, 0, 0)))
_, msg_len, done_len = _run_extend_cmd_via_source(
    ctx_len, ["", "L0", "2.5"], pick_points={1: (9.5, 0.0, 0.0)}
)
g_len = next(iter(ctx_len.model.by_name().values()))
check(
    done_len
    and isinstance(g_len, r3.LineCurve)
    and _dist3(g_len.PointAtEnd, r3.Point3d(12.5, 0, 0)) < 1e-12,
    f"457 AC2: typed length 2.5 at second prompt -> end (12.5,0,0) ({_pt_tuple(g_len.PointAtEnd)})",
)

# AC3: Type=Arc on an arc keeps radius within 1e-12
ctx_arc = _FakeCtx()
arc_dyn = _make_quarter_arc(radius=5.0)
ctx_arc.model.add("A0", arc_dyn)
_, msg_arc, done_arc = _run_extend_cmd_via_source(
    ctx_arc, ["Type=Arc", "", "A0", "-10,0,0"], pick_points={2: (0.0, 4.9, 0.0)}
)
g_arc = next(iter(ctx_arc.model.by_name().values()))
res_arc = g_arc.TryGetArc()
check(
    done_arc
    and res_arc is not None
    and abs(float(res_arc.Radius) - 5.0) < 1e-12
    and _dist3(g_arc.PointAtEnd, r3.Point3d(-5.0, 0.0, 0.0)) < 1e-9,
    f"457 AC3: Type=Arc dynamic pick (-10,0,0) keeps radius within 1e-12 (r={res_arc and res_arc.Radius}, end={_pt_tuple(g_arc.PointAtEnd)})",
)

# AC4: Pick behind the end (negative length) refused by name (OURS), zero doc mutation
ctx_neg = _FakeCtx()
l_neg = r3.LineCurve(r3.Point3d(0, 0, 0), r3.Point3d(10, 0, 0))
ctx_neg.model.add("L0", l_neg)
snap_neg = ctx_neg.model.ids_and_names()
cmd_neg, msg_neg, done_neg = _run_extend_cmd_via_source(
    ctx_neg, ["", "L0", "8,3,0"], pick_points={1: (9.5, 0.0, 0.0)}
)
check(
    not done_neg
    and "behind" in (msg_neg or "").lower()
    and "OURS" in (msg_neg or "")
    and ctx_neg.model.ids_and_names() == snap_neg
    and ctx_neg.undo.depth == 0,
    f"457 AC4: pick behind end refused by name (OURS) with zero doc mutation ({msg_neg!r})",
)

# Type=Smooth refused by name with zero doc mutation
ctx_sm = _FakeCtx()
ctx_sm.model.add("L0", r3.LineCurve(r3.Point3d(0, 0, 0), r3.Point3d(10, 0, 0)))
snap_sm = ctx_sm.model.ids_and_names()
_, msg_sm, done_sm = _run_extend_cmd_via_source(
    ctx_sm, ["Type=Smooth", "", "L0", "14,3,0"], pick_points={2: (9.5, 0.0, 0.0)}
)
check(
    not done_sm
    and "Smooth" in (msg_sm or "")
    and "not implemented" in (msg_sm or "")
    and ctx_sm.model.ids_and_names() == snap_sm
    and ctx_sm.undo.depth == 0,
    f"457 Smooth refusal leaves document untouched ({msg_sm!r})",
)

# AC5: Esc / cancel during pick leaves document unchanged + preview_curves check
ctx_esc = _FakeCtx()
l_esc = r3.LineCurve(r3.Point3d(0, 0, 0), r3.Point3d(10, 0, 0))
ctx_esc.model.add("L0", l_esc)
snap_esc = ctx_esc.model.ids_and_names()
cmd_esc, _, done_esc = _run_extend_cmd_via_source(
    ctx_esc, ["", "L0"], pick_points={1: (9.5, 0.0, 0.0)}
)
prev_fwd = cmd_esc.preview_curves(ctx_esc.geom_by_name, (14.0, 3.0, 0.0))
prev_neg = cmd_esc.preview_curves(ctx_esc.geom_by_name, (8.0, 3.0, 0.0))
check(
    not done_esc
    and cmd_esc.step_index == 2
    and len(prev_fwd) == 1
    and math.dist(prev_fwd[0][-1], (14.0, 0.0, 0.0)) < 1e-12
    and prev_neg == []
    and ctx_esc.model.ids_and_names() == snap_esc
    and ctx_esc.undo.depth == 0,
    f"457 AC5: Esc/abandon during pick + live preview_curves leaves document unchanged (fwd={prev_fwd}, neg={prev_neg})",
)
cancel_msg, cancel_done = cmd_esc.feed("", ctx_esc)
check(
    cancel_done and "cancelled" in (cancel_msg or "").lower()
    and ctx_esc.model.ids_and_names() == snap_esc and ctx_esc.undo.depth == 0,
    f"457 AC5: Enter/cancel at pick prompt leaves document unchanged ({cancel_msg!r})",
)

# .3dm save/reload round-trip when real rhino3dm is present
if _HAVE_RHINO3DM:
    import tempfile
    with tempfile.TemporaryDirectory() as tmpd:
        out_3dm = os.path.join(tmpd, "extend_dynamic.3dm")
        f3 = r3.File3dm()
        f3.Objects.AddCurve(g_dyn)
        f3.Objects.AddCurve(g_arc)
        f3.Write(out_3dm, 7)
        f3_back = r3.File3dm.Read(out_3dm)
        objs_back = [o.Geometry for o in f3_back.Objects]
        arc_back = objs_back[1].TryGetArc()
        check(
            len(objs_back) == 2
            and _dist3(objs_back[0].PointAtEnd, r3.Point3d(14, 0, 0)) < 1e-12
            and arc_back is not None
            and abs(float(arc_back.Radius) - 5.0) < 1e-12
            and _dist3(objs_back[1].PointAtEnd, r3.Point3d(-5, 0, 0)) < 1e-9,
            "457 .3dm save/reload preserves exact dynamic-extended line and arc geometry",
        )

print(f"\nSUMMARY: {checks} checks, {len(failures)} failures")
if failures:
    for f in failures:
        print(f"  FAILED: {f}")
    sys.exit(1)
