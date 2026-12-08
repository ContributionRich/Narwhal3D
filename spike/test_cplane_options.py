"""Regression tests for all declared CPlane options (`3Point`, `Rotate`, `Curve`,
`Surface`, `Object`, `Gumball`, `Through`, `View`, `Undo`, `Redo`, `All=Yes`).

Tests:
1. Direct Rust C ABI parity and refusal tests via ``narwhal3d/native_cplane_ops.py``
   against the compiled ``narwhal_pure_core`` library (``3Point``, ``Rotate``,
   ``Curve``, ``Surface``, ``Through``, ``from_xz``, missing-library refusal, and
   degenerate/non-finite input refusals).
2. Bounded per-viewport ``CPlaneHistory`` unit tests in ``narwhal3d/cplane.py``.
3. End-to-end ``CPlaneCmd`` command-flow tests (using real ``rhino3dm`` when
   installed, or cleanly isolated mock ``rhino3dm``/submodules on platforms
   without ``rhino3dm`` that restore ``sys.modules`` and ``narwhal3d`` package
   attributes completely on exit).
"""
from __future__ import annotations

from contextlib import contextmanager
import importlib.util
import math
import os
from pathlib import Path
import sys
import types

ROOT = Path(__file__).resolve().parents[1]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

checks: list[tuple[bool, str]] = []


def check(ok: bool, label: str):
    checks.append((bool(ok), label))
    print(("  ok   " if ok else "  FAIL ") + label)


def _load_direct(name: str, rel: str):
    spec = importlib.util.spec_from_file_location(name, ROOT / rel)
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


def _vec_close(a, b, tol=1e-9):
    return all(abs(x - y) <= tol for x, y in zip(a, b))


def _dot(a, b):
    return a[0] * b[0] + a[1] * b[1] + a[2] * b[2]


def _cross(a, b):
    return (
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    )


def _is_orthonormal(plane, tol=1e-9):
    x, y, z = plane.xaxis, plane.yaxis, plane.zaxis
    return (
        abs(math.sqrt(_dot(x, x)) - 1.0) <= tol
        and abs(math.sqrt(_dot(y, y)) - 1.0) <= tol
        and abs(math.sqrt(_dot(z, z)) - 1.0) <= tol
        and abs(_dot(x, y)) <= tol
        and _vec_close(_cross(x, y), z, tol)
    )


def _default_pure_core_path() -> Path | None:
    if sys.platform == "win32":
        candidates = [
            ROOT / "native/pure_core/target/release/narwhal_pure_core.dll",
            ROOT / "narwhal3d/native/narwhal_pure_core.dll",
        ]
    elif sys.platform == "darwin":
        candidates = [
            ROOT / "native/pure_core/target/release/libnarwhal_pure_core.dylib",
            ROOT / "narwhal3d/native/libnarwhal_pure_core.dylib",
        ]
    else:
        candidates = [
            ROOT / "native/pure_core/target/x86_64-unknown-linux-gnu/release/libnarwhal_pure_core.so",
            ROOT / "native/pure_core/target/release/libnarwhal_pure_core.so",
            ROOT / "narwhal3d/native/libnarwhal_pure_core.so",
        ]
    for path in candidates:
        if path.is_file():
            return path
    return None


@contextmanager
def _scoped_pure_core_env():
    """Scope build-tree `NARWHAL_PURE_CORE` fallback to the runner and restore
    the original environment (including unset state) on exit."""
    had_key = "NARWHAL_PURE_CORE" in os.environ
    saved_val = os.environ.get("NARWHAL_PURE_CORE")
    try:
        if not saved_val:
            found_lib = _default_pure_core_path()
            if found_lib is not None:
                os.environ["NARWHAL_PURE_CORE"] = str(found_lib)
        yield
    finally:
        if had_key:
            os.environ["NARWHAL_PURE_CORE"] = saved_val
        else:
            os.environ.pop("NARWHAL_PURE_CORE", None)


@contextmanager
def _isolated_narwhal_modules():
    """Load `cplane` and `native_cplane_ops` cleanly, restoring `sys.modules` and
    `narwhal3d` package attributes afterwards."""
    saved_modules = dict(sys.modules)
    existing_pkg = sys.modules.get("narwhal3d")
    saved_pkg_attrs = dict(existing_pkg.__dict__) if existing_pkg is not None else None
    try:
        if "narwhal3d" not in sys.modules:
            pkg = types.ModuleType("narwhal3d")
            pkg.__path__ = [str(ROOT / "narwhal3d")]
            sys.modules["narwhal3d"] = pkg
        else:
            pkg = sys.modules["narwhal3d"]
        cplane = _load_direct("narwhal3d.cplane", "narwhal3d/cplane.py")
        setattr(pkg, "cplane", cplane)
        native_ops = _load_direct("narwhal3d.native_cplane_ops", "narwhal3d/native_cplane_ops.py")
        setattr(pkg, "native_cplane_ops", native_ops)
        yield pkg, cplane, native_ops
    finally:
        for key in list(sys.modules.keys()):
            if key not in saved_modules:
                sys.modules.pop(key, None)
            elif sys.modules[key] is not saved_modules[key]:
                sys.modules[key] = saved_modules[key]
        if existing_pkg is not None and saved_pkg_attrs is not None:
            existing_pkg.__dict__.clear()
            existing_pkg.__dict__.update(saved_pkg_attrs)


def _run_native_and_history_tests():
    print("-- Native pure_core DLL parity & refusal tests --")
    with _isolated_narwhal_modules() as (_pkg, cplane, native_ops):
        native_ops.reload_binding()

        # 1. 3Point parity & degenerate refusal
        p_3pt = native_ops.cplane_from_3point((1, 2, 3), (4, 2, 3), (1, 2, 8))
        check(
            _is_orthonormal(p_3pt)
            and _vec_close(p_3pt.origin, (1.0, 2.0, 3.0))
            and _vec_close(p_3pt.xaxis, (1.0, 0.0, 0.0))
            and _vec_close(p_3pt.yaxis, (0.0, 0.0, 1.0))
            and _vec_close(p_3pt.zaxis, (0.0, -1.0, 0.0)),
            "DLL 3Point builds right-handed frame at p1->p2->p3",
        )
        # Non-axis-aligned 3Point: third point lies on the plane with v > 0 and w == 0.
        tilted = native_ops.cplane_from_3point((2, 1, 0), (5, 5, 0), (3, 1, 4))
        u3, v3, w3 = tilted.from_world((3, 1, 4))
        check(
            _is_orthonormal(tilted) and abs(w3) < 1e-9 and v3 > 0 and u3 > 0,
            "DLL 3Point places third point on +Y half-plane with local w == 0",
        )
        for label, bad_pts in (
            ("coincident p1==p2", ((0, 0, 0), (0, 0, 0), (0, 1, 0))),
            ("collinear p1,p2,p3", ((0, 0, 0), (1, 0, 0), (4, 0, 0))),
            ("non-finite coordinate", ((0, 0, 0), (1, 0, 0), (0, float("nan"), 0))),
        ):
            raised = False
            try:
                native_ops.cplane_from_3point(*bad_pts)
            except ValueError:
                raised = True
            check(raised, f"DLL 3Point refuses {label}")

        # 2. Rotate parity around X, Y, Z & invalid axis refusal
        rz = native_ops.cplane_rotate(cplane.WORLD_TOP, "Z", 90.0)
        check(
            _is_orthonormal(rz)
            and _vec_close(rz.origin, (0.0, 0.0, 0.0))
            and _vec_close(rz.xaxis, (0.0, 1.0, 0.0))
            and _vec_close(rz.yaxis, (-1.0, 0.0, 0.0)),
            "DLL Rotate Z +90 turns World Top X->Y, Y->-X",
        )
        rx = native_ops.cplane_rotate(cplane.WORLD_TOP, "x", 90.0)
        check(
            _is_orthonormal(rx)
            and _vec_close(rx.xaxis, (1.0, 0.0, 0.0))
            and _vec_close(rx.yaxis, (0.0, 0.0, 1.0))
            and _vec_close(rx.zaxis, (0.0, -1.0, 0.0)),
            "DLL Rotate X +90 matches World Front",
        )
        ry = native_ops.cplane_rotate(cplane.WORLD_TOP, "Y", -90.0)
        check(
            _is_orthonormal(ry)
            and _vec_close(ry.xaxis, (0.0, 0.0, 1.0))
            and _vec_close(ry.yaxis, (0.0, 1.0, 0.0)),
            "DLL Rotate Y -90 turns X->+Z",
        )
        bad_axis = False
        try:
            native_ops.cplane_rotate(cplane.WORLD_TOP, "W", 45.0)
        except ValueError:
            bad_axis = True
        check(bad_axis, "DLL Rotate refuses unknown axis 'W'")

        # 3. Curve perpendicular frame
        c_perp = native_ops.cplane_curve_perp((3, 4, 5), (1, 0, 0), hint_x=(1, 0, 0))
        check(
            _is_orthonormal(c_perp)
            and _vec_close(c_perp.origin, (3.0, 4.0, 5.0))
            and _vec_close(c_perp.zaxis, (1.0, 0.0, 0.0)),
            "DLL Curve perp aligns Z to curve tangent even when hint_x is parallel",
        )
        zero_tan = False
        try:
            native_ops.cplane_curve_perp((0, 0, 0), (0, 0, 0))
        except ValueError:
            zero_tan = True
        check(zero_tan, "DLL Curve perp refuses zero-length tangent")

        # 4. Surface tangent frame (including small regular derivatives & parallel refusal)
        s_tan = native_ops.cplane_surface_tangent(
            (1, 2, 3), (0, 1, 0), (0, 0, 1), (1, 0, 0)
        )
        check(
            _is_orthonormal(s_tan)
            and _vec_close(s_tan.origin, (1.0, 2.0, 3.0))
            and _vec_close(s_tan.xaxis, (0.0, 1.0, 0.0))
            and _vec_close(s_tan.yaxis, (0.0, 0.0, 1.0))
            and _vec_close(s_tan.zaxis, (1.0, 0.0, 0.0)),
            "DLL Surface tangent aligns X with du and Z with surface normal",
        )
        s_small = native_ops.cplane_surface_tangent(
            (1, 2, 3), (1e-5, 0, 0), (0, 1e-5, 0), (0, 0, -1e-10)
        )
        check(
            _is_orthonormal(s_small)
            and _vec_close(s_small.xaxis, (1.0, 0.0, 0.0))
            and _vec_close(s_small.zaxis, (0.0, 0.0, -1.0)),
            "DLL Surface tangent accepts regular small derivatives and preserves reversed normal",
        )
        s_par = False
        try:
            native_ops.cplane_surface_tangent((0, 0, 0), (1e-5, 0, 0), (2e-5, 0, 0), (0, 0, 0))
        except ValueError:
            s_par = True
        check(s_par, "DLL Surface tangent refuses parallel derivatives")

        # 5. Through frame & overflow refusal
        base = cplane.CPlane((1, 2, 0), (1, 0, 0), (0, 1, 0))
        th = native_ops.cplane_through(base, (9, -5, 6.25))
        check(
            _is_orthonormal(th)
            and _vec_close(th.origin, (1.0, 2.0, 6.25))
            and _vec_close(th.xaxis, base.xaxis)
            and _vec_close(th.yaxis, base.yaxis)
            and abs(th.from_world((9, -5, 6.25))[2]) < 1e-9,
            "DLL Through shifts origin along normal so target lies on plane",
        )
        th_ovf = False
        try:
            native_ops.cplane_through(
                cplane.CPlane((0, 0, -1e308), (1, 0, 0), (0, 1, 0)),
                (0, 0, 1e308),
            )
        except ValueError:
            th_ovf = True
        check(th_ovf, "DLL Through refuses overflowing coordinate offsets cleanly")

        # 6. Missing library refuses explicitly with no Python fallback
        saved_env = os.environ.get("NARWHAL_PURE_CORE")
        try:
            os.environ["NARWHAL_PURE_CORE"] = str(ROOT / "native/pure_core/nonexistent_lib.dll")
            native_ops.reload_binding()
            missing_err = None
            try:
                native_ops.cplane_from_3point((0, 0, 0), (1, 0, 0), (0, 1, 0))
            except RuntimeError as exc:
                missing_err = str(exc)
            check(
                missing_err is not None and "narwhal_pure_core" in missing_err,
                "Missing native library raises RuntimeError without Python fallback",
            )
        finally:
            if saved_env is None:
                os.environ.pop("NARWHAL_PURE_CORE", None)
            else:
                os.environ["NARWHAL_PURE_CORE"] = saved_env
            native_ops.reload_binding()

        # 7. Bounded per-viewport CPlaneHistory
        hist = cplane.CPlaneHistory(max_entries=3)
        p0 = cplane.WORLD_TOP
        p1 = cplane.WORLD_FRONT
        p2 = cplane.WORLD_RIGHT
        p3 = cplane.CPlane((1, 2, 3), (1, 0, 0), (0, 1, 0))
        p4 = cplane.CPlane((4, 5, 6), (1, 0, 0), (0, 1, 0))
        hist.record("vpA", p0, p0)  # no-op ignored
        check(not hist.can_undo("vpA"), "CPlaneHistory ignores identical plane transitions")
        hist.record("vpA", p0, p1)
        hist.record("vpA", p1, p2)
        hist.record("vpA", p2, p3)
        hist.record("vpA", p3, p4)  # bounded to 3: p0 evicted
        hist.record("vpB", p0, p2)  # independent viewport
        u1 = hist.undo("vpA", p4)
        u2 = hist.undo("vpA", u1)
        u3 = hist.undo("vpA", u2)
        u4 = hist.undo("vpA", u3)
        r1 = hist.redo("vpA", u3)
        check(
            u1 == p3 and u2 == p2 and u3 == p1 and u4 is None and r1 == p2
            and hist.can_undo("vpB") and not hist.can_redo("vpB"),
            "CPlaneHistory enforces bound, undo/redo sequence, and per-viewport isolation",
        )


@contextmanager
def _isolated_commands_env():
    """Yield `(commands, cplane, make_geom)` using real `rhino3dm` if installed, or
    isolated mock modules if `rhino3dm` is absent. Always restores `sys.modules`
    and `narwhal3d` package attributes cleanly."""
    saved_modules = dict(sys.modules)
    existing_pkg = sys.modules.get("narwhal3d")
    saved_pkg_attrs = dict(existing_pkg.__dict__) if existing_pkg is not None else None
    try:
        try:
            import rhino3dm as real_r3  # noqa: F401
            has_r3 = True
        except ModuleNotFoundError:
            has_r3 = False

        if has_r3:
            if "narwhal3d" not in sys.modules:
                pkg = types.ModuleType("narwhal3d")
                pkg.__path__ = [str(ROOT / "narwhal3d")]
                sys.modules["narwhal3d"] = pkg
            cplane = _load_direct("narwhal3d.cplane", "narwhal3d/cplane.py")
            commands = _load_direct("narwhal3d.commands", "narwhal3d/commands.py")
            bridge = sys.modules["narwhal3d.bridge"]

            def make_line(a, b):
                return bridge.make_line(a, b)

            def make_planar_face():
                # 4x4 square in YZ at x=3, facing +X
                b = bridge.make_box((3, 0, 0), (3, 4, 4), 1)
                return b

            def make_plane_srf():
                import rhino3dm as r3
                pl = r3.Plane(
                    r3.Point3d(0, 0, 5),
                    r3.Vector3d(1, 0, 0),
                    r3.Vector3d(0, 1, 0),
                )
                return r3.PlaneSurface(pl, r3.Interval(0, 10), r3.Interval(0, 10))

            def make_point(xyz):
                import rhino3dm as r3
                return r3.Point(r3.Point3d(*xyz))

            def make_nonplanar():
                return bridge.make_box((0, 0, 0), (2, 2, 0), 2)

            def make_planar_curve():
                return bridge.make_circle((0, 0, 5), 3.0)

            class _Helpers:
                line = staticmethod(make_line)
                planar_curve_xy = staticmethod(make_planar_curve)
                plane_surface = staticmethod(make_plane_srf)
                point = staticmethod(make_point)
                nonplanar = staticmethod(make_nonplanar)

            yield commands, cplane, _Helpers
            return

        # Platform without rhino3dm: install minimal mock modules in an isolated scope.
        class _Pt:
            def __init__(self, x, y, z):
                self.X, self.Y, self.Z = float(x), float(y), float(z)

        class _Interval:
            def __init__(self, t0, t1):
                self.T0, self.T1 = float(t0), float(t1)

        class _Plane:
            def __init__(self, origin, x, y):
                self.Origin = _Pt(*origin)
                self.XAxis = _Pt(*x)
                self.YAxis = _Pt(*y)
                z = _cross(x, y)
                self.ZAxis = _Pt(*z)

        class _MockCurve:
            def __init__(self, start, end, plane=None, circle_plane=None):
                self._a = tuple(float(v) for v in start)
                self._b = tuple(float(v) for v in end)
                self.Domain = _Interval(0.0, 1.0)
                self._plane = plane
                self._circle_plane = circle_plane

            def ClosestPoint(self, pick):
                d = tuple(self._b[i] - self._a[i] for i in range(3))
                dd = _dot(d, d) or 1.0
                w = tuple(pick[i] - self._a[i] for i in range(3))
                t = max(0.0, min(1.0, _dot(w, d) / dd))
                return True, t

            def PointAt(self, t):
                return _Pt(*(self._a[i] + (self._b[i] - self._a[i]) * t for i in range(3)))

            def TangentAt(self, _t):
                d = tuple(self._b[i] - self._a[i] for i in range(3))
                length = math.sqrt(_dot(d, d)) or 1.0
                return _Pt(*(d[i] / length for i in range(3)))

            def TryGetCircle(self):
                if self._circle_plane is not None:
                    return types.SimpleNamespace(Plane=self._circle_plane)
                return None

            def TryGetArc(self):
                return None

        class _MockSurface:
            def __init__(self, origin, x, y, planar=True):
                self._o = origin
                self._x = x
                self._y = y
                self._z = _cross(x, y)
                self._planar = planar

            def Domain(self, direction):
                return _Interval(0.0, 10.0)

            def IsPlanar(self):
                return self._planar

            def FrameAt(self, u, v):
                if not self._planar:
                    return False, None
                pt = self.PointAt(u, v)
                return True, _Plane((pt.X, pt.Y, pt.Z), self._x, self._y)

            def ClosestPoint(self, pick):
                d = tuple(pick[i] - self._o[i] for i in range(3))
                u = max(0.0, min(10.0, _dot(d, self._x)))
                v = max(0.0, min(10.0, _dot(d, self._y)))
                return True, u, v

            def PointAt(self, u, v):
                return _Pt(*(self._o[i] + u * self._x[i] + v * self._y[i] for i in range(3)))

            def NormalAt(self, _u, _v):
                return _Pt(*self._z)

        class _MockPointObj:
            def __init__(self, xyz):
                self.Location = _Pt(*xyz)

        class _MockNonPlanar:
            def __init__(self):
                self.Faces = [object(), object()]

        class _MockTriangulatedBrep:
            def __init__(self, master=None):
                # Faceted proxy face deliberately tilted wrong to detect proxy leakage!
                self.Faces = [
                    types.SimpleNamespace(
                        ToNurbsSurface=lambda: _MockSurface((99, 99, 99), (0, 1, 0), (0, 0, 1)),
                        OrientationIsReversed=False,
                    )
                ]
                self._master = master

            def GetUserString(self, key):
                return "triangulated" if key == "Narwhal3D:DocumentForm" else ""

        r3 = types.ModuleType("rhino3dm")
        r3.Point3d = _Pt
        r3.Vector3d = _Pt
        r3.Interval = _Interval
        r3.Curve = _MockCurve
        r3.Surface = _MockSurface
        r3.Brep = type("Brep", (), {})
        r3.Point = _MockPointObj
        r3.ObjectMode = types.SimpleNamespace(Normal=0, Hidden=1, Locked=2)
        sys.modules["rhino3dm"] = r3

        pkg = types.ModuleType("narwhal3d")
        pkg.__path__ = [str(ROOT / "narwhal3d")]
        sys.modules["narwhal3d"] = pkg

        cplane = _load_direct("narwhal3d.cplane", "narwhal3d/cplane.py")
        setattr(pkg, "cplane", cplane)
        _load_direct("narwhal3d.options", "narwhal3d/options.py")
        _load_direct("narwhal3d.coords", "narwhal3d/coords.py")
        _load_direct("narwhal3d.undo", "narwhal3d/undo.py")
        _load_direct("narwhal3d.named_cplanes", "narwhal3d/named_cplanes.py")
        _load_direct("narwhal3d.native_cplane_ops", "narwhal3d/native_cplane_ops.py")

        # Minimal stubs for unrelated modules imported at top level by `commands.py`.
        bridge_stub = types.ModuleType("narwhal3d.bridge")
        bridge_stub.LOFT_STYLES = ("Normal", "Loose", "Tight", "Straight", "Uniform")

        def _stub_planar_face_shape(g):
            # Mirror real bridge.planar_face_shape: inspect master when present,
            # otherwise fall back to a 1-face planar Brep without checking DocumentForm.
            master = getattr(g, "_master", None)
            if master is not None:
                return getattr(g, "_planar_master", None)
            faces = getattr(g, "Faces", None)
            if faces and len(faces) == 1:
                srf = faces[0].ToNurbsSurface() if callable(getattr(faces[0], "ToNurbsSurface", None)) else faces[0]
                if callable(getattr(srf, "IsPlanar", None)) and srf.IsPlanar():
                    return srf
            return None

        def _stub_face_plane(face):
            if callable(getattr(face, "IsPlanar", None)) and face.IsPlanar():
                return (face._o, face._x, face._y, face._z)
            return None

        occt_stub = types.SimpleNamespace(
            nearest_face_frame=lambda master, pick: master(pick),
            face_plane=_stub_face_plane,
        )
        bridge_stub._occt = lambda: occt_stub
        bridge_stub.planar_face_shape = _stub_planar_face_shape
        bridge_stub._true_plane_normal = lambda g: (
            (g._plane.ZAxis.X, g._plane.ZAxis.Y, g._plane.ZAxis.Z)
            if getattr(g, "_plane", None) is not None else None
        )
        sys.modules["narwhal3d.bridge"] = bridge_stub

        kernel_stub = types.ModuleType("narwhal3d.kernel")
        kernel_stub.DOCUMENT_FORM_KEY = "Narwhal3D:DocumentForm"
        kernel_stub.MESH_DERIVED = "mesh_derived"
        kernel_stub.master_of = lambda g: getattr(g, "_master", None)
        kernel_stub.representation_of = lambda g: getattr(g, "_rep", "")
        kernel_stub.looks_tessellated = lambda _g: False
        sys.modules["narwhal3d.kernel"] = kernel_stub

        nearest_stub = types.ModuleType("narwhal3d.nearest")

        def _srf_deriv(surface, u, v, dom, direction):
            h = (dom.T1 - dom.T0) * 1e-6 or 1e-9
            t = u if direction == 0 else v
            t0, t1 = max(t - h, dom.T0), min(t + h, dom.T1)
            p0 = surface.PointAt(t0, v) if direction == 0 else surface.PointAt(u, t0)
            p1 = surface.PointAt(t1, v) if direction == 0 else surface.PointAt(u, t1)
            dt = (t1 - t0) or 1e-12
            return ((p1.X - p0.X) / dt, (p1.Y - p0.Y) / dt, (p1.Z - p0.Z) / dt)

        def _closest_point_on_curve(curve, pick, tolerance=None):
            res = curve.ClosestPoint(pick)
            t = res[1] if isinstance(res, tuple) else res
            pt = curve.PointAt(t)
            return types.SimpleNamespace(t=t, point=(pt.X, pt.Y, pt.Z))

        def _closest_point_on_surface(surface, pick, tolerance=None):
            res = surface.ClosestPoint(pick)
            u, v = float(res[1]), float(res[2])
            pt = surface.PointAt(u, v)
            p_xyz = (pt.X, pt.Y, pt.Z)
            return types.SimpleNamespace(
                u=u, v=v, point=p_xyz, distance=math.dist(p_xyz, pick)
            )

        nearest_stub._srf_deriv = _srf_deriv
        nearest_stub.closest_point_on_curve = _closest_point_on_curve
        nearest_stub.closest_point_on_surface = _closest_point_on_surface
        sys.modules["narwhal3d.nearest"] = nearest_stub

        model_stub = types.ModuleType("narwhal3d.model")
        model_stub.NarwhalModel = type("NarwhalModel", (), {})
        sys.modules["narwhal3d.model"] = model_stub

        sel_stub = types.ModuleType("narwhal3d.selection_state")
        sel_stub.begin_command = lambda _m: None
        sel_stub.selection_changed = lambda _m, _f: None
        sel_stub.last_batch = lambda _m: []
        sel_stub.previous_selection = lambda _m: []
        sys.modules["narwhal3d.selection_state"] = sel_stub

        for pure_mod in ("gumball", "osnap", "grid_settings", "divide", "isolate_state"):
            _load_direct(f"narwhal3d.{pure_mod}", f"narwhal3d/{pure_mod}.py")

        for mod_name in (
            "curve_inputs", "coil", "conics", "catenary", "tween", "handlecurve",
            "nurbs_data", "native_command", "native_document_adapter",
            "native_metadata", "project", "extend",
            "user_text", "layer_states", "alias_table", "document_clipboard",
        ):
            m = types.ModuleType(f"narwhal3d.{mod_name}")
            if mod_name == "native_command":
                m.APPLY_NONE = 0
                m.APPLY_VIEWPORT = 1
                m.INPUT_TEXT = 0
                m.PROMPT = 0
                m.EFFECT = 1
                m.EFFECT_CREATE_POINT = 1
                m.APPLIED = 0
                m.CommandError = RuntimeError
                m.Unsupported = RuntimeError
                for cname in (
                    "POINT", "MOVE", "LINE", "CIRCLE", "ROTATE", "SCALE", "COPY",
                    "MIRROR", "HIDE", "LOCK", "SHOW", "UNLOCK", "DELETE",
                ):
                    setattr(m, f"COMMAND_{cname}", 1)
                for ename in (
                    "TRANSLATE_OBJECTS", "CREATE_LINE", "CREATE_CIRCLE",
                    "TRANSFORM_OBJECTS", "COPY_OBJECTS", "COPY_TRANSFORMED",
                    "HIDE_OBJECTS", "LOCK_OBJECTS", "SHOW_HIDDEN",
                    "UNLOCK_LOCKED", "DELETE_OBJECTS",
                ):
                    setattr(m, f"EFFECT_{ename}", 1)
            elif mod_name == "curve_inputs":
                m.CurveInputError = ValueError
                m.PickSequence = type("PickSequence", (), {})
            elif mod_name == "alias_table":
                m.AliasTable = type("AliasTable", (), {})
            sys.modules[f"narwhal3d.{mod_name}"] = m

        commands = _load_direct("narwhal3d.commands", "narwhal3d/commands.py")

        class _Helpers:
            @staticmethod
            def line(a, b):
                return _MockCurve(a, b)

            @staticmethod
            def planar_curve_xy():
                return _MockCurve((2, 0, 5), (0, 2, 5), plane=_Plane((0, 0, 5), (1, 0, 0), (0, 1, 0)))

            @staticmethod
            def circle_xy():
                return _MockCurve(
                    (2, 0, 5),
                    (2, 0, 5),
                    circle_plane=_Plane((0, 0, 5), (1, 0, 0), (0, 1, 0)),
                )

            @staticmethod
            def plane_surface():
                return _MockSurface((0, 0, 5), (1, 0, 0), (0, 1, 0), planar=True)

            @staticmethod
            def curved_surface():
                return _MockSurface((0, 0, 0), (1, 0, 0), (0, 1, 0), planar=False)

            @staticmethod
            def triangulated_with_master():
                return _MockTriangulatedBrep(
                    master=lambda pick: (
                        (pick[0], pick[1], 7.0),
                        (1.0, 0.0, 0.0),
                        (0.0, 1.0, 0.0),
                        (0.0, 0.0, 1.0),
                    )
                )

            @staticmethod
            def triangulated_without_master():
                return _MockTriangulatedBrep(master=None)

            @staticmethod
            def triangulated_nonplanar_master():
                # Non-planar master (`_planar_master` absent), planar single proxy facet.
                return _MockTriangulatedBrep(master=lambda pick: (pick, (1, 0, 0), (0, 1, 0), (0, 0, 1)))

            @staticmethod
            def trimmed_brep():
                srf = _MockSurface((0, 0, 5), (1, 0, 0), (0, 1, 0), planar=True)
                face = types.SimpleNamespace(
                    ToNurbsSurface=lambda: srf,
                    OrientationIsReversed=False,
                    Loops=[object(), object()],
                )
                return types.SimpleNamespace(Faces=[face], IsSurface=False)

            @staticmethod
            def point(xyz):
                return _MockPointObj(xyz)

            @staticmethod
            def nonplanar():
                return _MockNonPlanar()

        yield commands, cplane, _Helpers
    finally:
        for key in list(sys.modules.keys()):
            if key not in saved_modules:
                sys.modules.pop(key, None)
            elif sys.modules[key] is not saved_modules[key]:
                sys.modules[key] = saved_modules[key]
        if existing_pkg is not None and saved_pkg_attrs is not None:
            existing_pkg.__dict__.clear()
            existing_pkg.__dict__.update(saved_pkg_attrs)


def _run_command_tests():
    print("-- CPlaneCmd end-to-end command option tests --")
    with _isolated_commands_env() as (commands, cplane, helpers):

        class _Sel:
            def __init__(self, name):
                self.name = name

        class _MockCtx:
            def __init__(self, plane=None, *, view_frame=None, gumball=None, vp="Perspective"):
                self.model = None
                self.geoms = {}
                self.selected = []
                self.vp = vp
                self.planes = {vp: plane or cplane.WORLD_TOP}
                self.view_frame = view_frame
                self.gumball = gumball
                self.reject_set = False

            def add(self, name, geom):
                self.geoms[name] = geom

            def geom_by_name(self, name):
                for k, v in self.geoms.items():
                    if k.lower() == (name or "").lower():
                        return v
                return None

            def selected_objects(self):
                return [_Sel(n) for n in self.selected]

            def active_viewport_id(self):
                return self.vp

            def active_cplane(self):
                return self.planes[self.vp]

            def set_active_cplane(self, plane):
                if self.reject_set:
                    return False
                self.planes[self.vp] = plane
                return True

            def active_view_frame(self):
                return self.view_frame

            def gumball_frame(self):
                return self.gumball

        def drive(lines, ctx, select=()):
            ctx.selected = list(select)
            cmd = type(commands.COMMANDS["cplane"])()
            msg, done = cmd.begin(ctx)
            for line in lines:
                if done:
                    break
                msg, done = cmd.feed(line, ctx)
            return cmd, msg, done

        # 1. Exact prompt & World identity & All=Yes refusal preserved
        ctx = _MockCtx(cplane.WORLD_TOP)
        cmd, msg, done = drive([], ctx)
        p0 = cmd.prompt
        m_all, d_all = cmd.feed("All=Yes", ctx)
        check(
            p0 == (
                "CPlane origin <0.000,0.000,0.000> ( All=No  Curve  Elevation  "
                "Gumball  Object  Rotate  Surface  Through  View  World  3Point  "
                "Undo  Redo ):"
            )
            and not d_all
            and "All=Yes" in (m_all or "")
            and not cmd.opt["All"]
            and ctx.active_cplane() is cplane.WORLD_TOP,
            "CPlane prompt matches measured contract and All=Yes explicitly refuses",
        )

        # 2. 3Point + Undo + Redo sequence
        c1, m1, d1 = drive(["3Point", "1,2,3", "4,2,3", "1,2,8"], ctx)
        p_after_3pt = ctx.active_cplane()
        check(
            d1 and m1 is None and _is_orthonormal(p_after_3pt)
            and _vec_close(p_after_3pt.origin, (1, 2, 3))
            and _vec_close(p_after_3pt.xaxis, (1, 0, 0))
            and _vec_close(p_after_3pt.yaxis, (0, 0, 1)),
            "CPlane 3Point sets active CPlane from three picked points",
        )

        # Collinear 3Point refuses without changing active CPlane
        c_bad, m_bad, d_bad = drive(["3Point", "0,0,0", "1,0,0", "3,0,0"], ctx)
        check(
            d_bad and "3Point" in (m_bad or "") and ctx.active_cplane() == p_after_3pt,
            "CPlane 3Point refuses collinear points and leaves active CPlane unchanged",
        )

        # Undo -> Redo -> Undo
        _, m_u1, d_u1 = drive(["Undo"], ctx)
        check(
            d_u1 and ctx.active_cplane() is cplane.WORLD_TOP,
            f"CPlane Undo restores previous CPlane ({m_u1!r})",
        )
        _, m_r1, d_r1 = drive(["Redo"], ctx)
        check(
            d_r1 and ctx.active_cplane() == p_after_3pt,
            f"CPlane Redo re-applies undone CPlane ({m_r1!r})",
        )
        drive(["Undo"], ctx)
        _, m_u_empty, d_u_empty = drive(["Undo"], ctx)
        check(
            d_u_empty and "Undo" in (m_u_empty or "") and ctx.active_cplane() is cplane.WORLD_TOP,
            "CPlane Undo on empty stack reports nothing to Undo cleanly",
        )

        # 3. Rotate (X, Y, Z + Enter default Z)
        ctx_rot = _MockCtx(cplane.WORLD_TOP)
        _, m_rz, d_rz = drive(["Rotate", "", "90"], ctx_rot)
        check(
            d_rz and m_rz is None
            and _vec_close(ctx_rot.active_cplane().xaxis, (0, 1, 0))
            and _vec_close(ctx_rot.active_cplane().yaxis, (-1, 0, 0)),
            "CPlane Rotate with Enter default axis uses Z and rotates 90 deg",
        )
        _, m_rx, d_rx = drive(["Rotate", "X", "90"], _MockCtx(cplane.WORLD_TOP))
        ctx_rx = _MockCtx(cplane.WORLD_TOP)
        drive(["Rotate", "X", "90"], ctx_rx)
        check(
            _vec_close(ctx_rx.active_cplane().yaxis, (0, 0, 1))
            and _vec_close(ctx_rx.active_cplane().zaxis, (0, -1, 0)),
            "CPlane Rotate X 90 matches Front orientation",
        )

        # 4. Through
        ctx_th = _MockCtx(cplane.WORLD_TOP)
        _, m_th, d_th = drive(["Through", "7,-3,4.5"], ctx_th)
        check(
            d_th and m_th is None
            and _vec_close(ctx_th.active_cplane().origin, (0, 0, 4.5))
            and _vec_close(ctx_th.active_cplane().xaxis, (1, 0, 0)),
            "CPlane Through moves plane along normal through picked point",
        )

        # 5. Curve
        ctx_crv = _MockCtx(cplane.WORLD_TOP)
        ctx_crv.add("L", helpers.line((0, 0, 0), (10, 0, 0)))
        _, m_crv, d_crv = drive(["Curve", "L", "4,2,0"], ctx_crv)
        check(
            d_crv and m_crv is None
            and _vec_close(ctx_crv.active_cplane().origin, (4, 0, 0))
            and _vec_close(ctx_crv.active_cplane().zaxis, (1, 0, 0)),
            "CPlane Curve orients plane perpendicular to curve at closest point",
        )

        # 6. Surface
        ctx_srf = _MockCtx(cplane.WORLD_TOP)
        ctx_srf.add("S", helpers.plane_surface())
        _, m_srf, d_srf = drive(["Surface", "S", "2,3,10"], ctx_srf)
        check(
            d_srf and m_srf is None
            and _vec_close(ctx_srf.active_cplane().origin, (2, 3, 5))
            and _vec_close(ctx_srf.active_cplane().zaxis, (0, 0, 1)),
            "CPlane Surface sets tangent plane at closest surface point",
        )

        # 7. Object (planar surface, point, circle center, planar curve, and refusals)
        ctx_obj = _MockCtx(cplane.WORLD_TOP)
        ctx_obj.add("S", helpers.plane_surface())
        ctx_obj.add("P", helpers.point((5, 6, 7)))
        ctx_obj.add("NP", helpers.nonplanar())
        _, m_os, d_os = drive(["Object", "S"], ctx_obj)
        check(
            d_os and m_os is None
            and _vec_close(ctx_obj.active_cplane().origin, (5, 5, 5))
            and _vec_close(ctx_obj.active_cplane().zaxis, (0, 0, 1)),
            "CPlane Object aligns to planar surface via IsPlanar/FrameAt",
        )
        _, m_op, d_op = drive(["Object", "P"], ctx_obj)
        check(
            d_op and m_op is None and _vec_close(ctx_obj.active_cplane().origin, (5, 6, 7)),
            "CPlane Object moves origin to point object",
        )
        ctx_obj.add("C", helpers.planar_curve_xy())
        _, m_oc, d_oc = drive(["Object", "C"], ctx_obj)
        check(
            d_oc and m_oc is None and _vec_close(ctx_obj.active_cplane().zaxis, (0, 0, 1)),
            "CPlane Object aligns to planar curve",
        )
        if hasattr(helpers, "circle_xy"):
            ctx_obj.add("CIR", helpers.circle_xy())
            _, m_cir, d_cir = drive(["Object", "CIR"], ctx_obj)
            check(
                d_cir and m_cir is None
                and _vec_close(ctx_obj.active_cplane().origin, (0, 0, 5))
                and _vec_close(ctx_obj.active_cplane().zaxis, (0, 0, 1)),
                "CPlane Object uses circle center (0,0,5) via direct TryGetCircle",
            )
        if hasattr(helpers, "curved_surface"):
            ctx_obj.add("CURVED", helpers.curved_surface())
            before_cs = ctx_obj.active_cplane()
            _, m_cs, d_cs = drive(["Object", "CURVED"], ctx_obj)
            check(
                d_cs and "not planar" in (m_cs or "") and ctx_obj.active_cplane() == before_cs,
                "CPlane Object refuses non-planar surface",
            )
        if hasattr(helpers, "triangulated_with_master"):
            ctx_tri = _MockCtx(cplane.WORLD_TOP)
            ctx_tri.add("TRI_M", helpers.triangulated_with_master())
            ctx_tri.add("TRI_NO", helpers.triangulated_without_master())
            _, m_tm, d_tm = drive(["Surface", "TRI_M", "1,2,7"], ctx_tri)
            check(
                d_tm and m_tm is None
                and _vec_close(ctx_tri.active_cplane().origin, (1, 2, 7))
                and _vec_close(ctx_tri.active_cplane().zaxis, (0, 0, 1)),
                "CPlane Surface evaluates exact master when Brep is triangulated proxy",
            )
            before_tno = ctx_tri.active_cplane()
            _, m_tno, d_tno = drive(["Surface", "TRI_NO", "1,2,0"], ctx_tri)
            check(
                d_tno and "triangulated" in (m_tno or "") and ctx_tri.active_cplane() == before_tno,
                "CPlane Surface refuses triangulated proxy without an exact master",
            )
            _, m_ono, d_ono = drive(["Object", "TRI_NO"], ctx_tri)
            check(
                d_ono and "triangulated" in (m_ono or "") and ctx_tri.active_cplane() == before_tno,
                "CPlane Object refuses single-facet triangulated proxy without an exact master",
            )
            ctx_tri.add("TRI_NP", helpers.triangulated_nonplanar_master())
            _, m_onp_m, d_onp_m = drive(["Object", "TRI_NP"], ctx_tri)
            check(
                d_onp_m and "not planar" in (m_onp_m or "") and ctx_tri.active_cplane() == before_tno,
                "CPlane Object refuses non-planar master-backed proxy without leaking proxy facet",
            )
            ctx_tri.add("TRIM", helpers.trimmed_brep())
            _, m_trim, d_trim = drive(["Surface", "TRIM", "2,2,10"], ctx_tri)
            check(
                d_trim and "trimmed Brep" in (m_trim or "") and ctx_tri.active_cplane() == before_tno,
                "CPlane Surface refuses trimmed Brep face when OCCT trim evaluator is unavailable",
            )
        before_np = ctx_obj.active_cplane()
        _, m_onp, d_onp = drive(["Object", "NP"], ctx_obj)
        check(
            d_onp and "Object" in (m_onp or "") and ctx_obj.active_cplane() == before_np,
            "CPlane Object explicitly refuses non-planar solid/polysurface",
        )

        # Curve step-0 exact option precedence vs non-option object names
        ctx_prec = _MockCtx(cplane.WORLD_TOP)
        ctx_prec.add("Undo", helpers.line((0, 0, 0), (10, 0, 0)))
        ctx_prec.add("Rail", helpers.line((0, 0, 2), (0, 10, 2)))
        drive(["World", "Front"], ctx_prec)
        _, m_prec_u, d_prec_u = drive(["Curve", "Undo"], ctx_prec)
        check(
            d_prec_u and "restored" in (m_prec_u or "") and ctx_prec.active_cplane() is cplane.WORLD_TOP,
            "CPlane Curve gives exact option Undo precedence over curve named 'Undo'",
        )
        _, m_prec_r, d_prec_r = drive(["Curve", "Rail", "0,5,2"], ctx_prec)
        check(
            d_prec_r and m_prec_r is None
            and _vec_close(ctx_prec.active_cplane().origin, (0, 5, 2))
            and _vec_close(ctx_prec.active_cplane().zaxis, (0, 1, 0)),
            "CPlane Curve advances non-option curve name 'Rail' to point prompt",
        )

        # Curve / Surface type refusals and set_active_cplane failure
        _, m_bad_crv, d_bad_crv = drive(["Curve", "NP", "0,0,0"], ctx_obj)
        check(
            d_bad_crv and "Curve" in (m_bad_crv or "") and ctx_obj.active_cplane() == before_np,
            "CPlane Curve refuses non-curve object without changing CPlane",
        )
        _, m_bad_srf, d_bad_srf = drive(["Surface", "C", "0,0,0"], ctx_obj)
        check(
            d_bad_srf and "Surface" in (m_bad_srf or "") and ctx_obj.active_cplane() == before_np,
            "CPlane Surface refuses non-surface object without changing CPlane",
        )
        ctx_ro = _MockCtx(cplane.WORLD_TOP)
        ctx_ro.reject_set = True
        _, m_ro, d_ro = drive(["Through", "0,0,4"], ctx_ro)
        check(
            d_ro and "no active viewport" in (m_ro or ""),
            "CPlane refuses cleanly when set_active_cplane returns False",
        )

        # 8. View (available vs unavailable refusal)
        view_pl = cplane.from_camera((0, 1, 0), (0, 0, 1))
        ctx_view = _MockCtx(cplane.CPlane((3, 4, 5), (1, 0, 0), (0, 1, 0)), view_frame=view_pl)
        _, m_v, d_v = drive(["View"], ctx_view)
        check(
            d_v and m_v is None
            and _vec_close(ctx_view.active_cplane().origin, (3, 4, 5))
            and _vec_close(ctx_view.active_cplane().xaxis, view_pl.xaxis)
            and _vec_close(ctx_view.active_cplane().yaxis, view_pl.yaxis),
            "CPlane View aligns orientation parallel to view camera while keeping origin",
        )
        ctx_noview = _MockCtx(cplane.WORLD_TOP, view_frame=None)
        _, m_nv, d_nv = drive(["View"], ctx_noview)
        check(
            d_nv and "View" in (m_nv or "") and ctx_noview.active_cplane() is cplane.WORLD_TOP,
            "CPlane View explicitly refuses when viewport camera frame is unavailable",
        )

        # 9. Gumball (available vs unavailable refusal)
        gb_plane = cplane.CPlane((0, 0, 0), (0, 1, 0), (0, 0, 1))
        ctx_gb = _MockCtx(cplane.WORLD_TOP, gumball=((2, 3, 4), gb_plane))
        _, m_gb, d_gb = drive(["Gumball"], ctx_gb)
        check(
            d_gb and m_gb is None
            and _vec_close(ctx_gb.active_cplane().origin, (2, 3, 4))
            and _vec_close(ctx_gb.active_cplane().xaxis, (0, 1, 0))
            and _vec_close(ctx_gb.active_cplane().yaxis, (0, 0, 1)),
            "CPlane Gumball adopts gumball origin and orientation",
        )
        ctx_nogb = _MockCtx(cplane.WORLD_TOP, gumball=None)
        _, m_ngb, d_ngb = drive(["Gumball"], ctx_nogb)
        check(
            d_ngb and "Gumball" in (m_ngb or "") and ctx_nogb.active_cplane() is cplane.WORLD_TOP,
            "CPlane Gumball explicitly refuses when gumball frame is unavailable",
        )

        # 10. Per-viewport Undo/Redo isolation via CPlaneCmd
        ctx_multi = _MockCtx(cplane.WORLD_TOP, vp="Top")
        ctx_multi.planes["Front"] = cplane.WORLD_FRONT
        drive(["1,0,0"], ctx_multi)
        ctx_multi.vp = "Front"
        drive(["0,0,5"], ctx_multi)
        drive(["Undo"], ctx_multi)
        check(
            ctx_multi.planes["Front"] is cplane.WORLD_FRONT
            and _vec_close(ctx_multi.planes["Top"].origin, (1, 0, 0)),
            "CPlane Undo in Front viewport does not alter Top viewport",
        )

        # 11. NamedCPlane Restore shares CPlaneHistory with CPlane Undo/Redo
        ctx_ncp = _MockCtx(cplane.WORLD_TOP)
        ncp_save = type(commands.COMMANDS["namedcplane"])()
        ncp_save.begin(ctx_ncp)
        ncp_save.feed("SaveAs=SavedTop", ctx_ncp)
        drive(["World", "Front"], ctx_ncp)
        drive(["World", "Right"], ctx_ncp)
        drive(["Undo"], ctx_ncp)  # now back at Front; Redo has Right
        ncp_rest = type(commands.COMMANDS["namedcplane"])()
        ncp_rest.begin(ctx_ncp)
        m_nr, d_nr = ncp_rest.feed("Restore=SavedTop", ctx_ncp)
        restored_plane = ctx_ncp.active_cplane()
        _, m_nr_empty, d_nr_empty = drive(["Redo"], ctx_ncp)  # stale Right Redo cleared
        _, m_nu, d_nu = drive(["Undo"], ctx_ncp)  # must restore Front, not Top
        undone_to_front = ctx_ncp.active_cplane() is cplane.WORLD_FRONT
        _, m_nredo, d_nredo = drive(["Redo"], ctx_ncp)  # must restore SavedTop, not Right
        check(
            d_nr and restored_plane is cplane.WORLD_TOP
            and d_nr_empty and "nothing to Redo" in (m_nr_empty or "")
            and d_nu and undone_to_front
            and d_nredo and ctx_ncp.active_cplane() is cplane.WORLD_TOP,
            "NamedCPlane Restore records in shared CPlaneHistory, clears stale Redo, and Undo restores Front",
        )


def main():
    before_mods = set(sys.modules.keys())
    with _scoped_pure_core_env():
        _run_native_and_history_tests()
        _run_command_tests()
    after_mods = set(sys.modules.keys())
    check(
        before_mods == after_mods,
        "Isolated test helpers restore sys.modules cleanly on exit",
    )
    passed = sum(1 for ok, _ in checks if ok)
    failed = [lbl for ok, lbl in checks if not ok]
    print(f"Summary: {passed}/{len(checks)} passed")
    if failed:
        raise SystemExit(f"Failed checks: {failed}")


if __name__ == "__main__":
    main()
