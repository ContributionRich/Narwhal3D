"""Regression tests for all declared CPlane options (`3Point`, `Rotate`, `Curve`,
`Surface`, `Object`, `Gumball`, `Through`, `View`, `Undo`, `Redo`, `All=Yes`).

Tests:
1. Direct Rust C ABI parity and refusal tests via ``narwhal3d/native_cplane_ops.py``
   against the compiled ``narwhal_pure_core`` library (``3Point``, two-point ``Rotate``
   with typed angle and two reference points, ``Curve``, ``Surface``, ``Through``,
   ``from_xz``, missing-library refusal, degenerate/non-finite input refusals, and
   Rust-owned bounded per-viewport ``CPlaneHistory``).
2. Located-face ``occt_backend.nearest_face_frame`` regression test (verifying
   ``BRep_Tool.Surface_s(face)`` is not double-transformed by ``face.Location()``).
3. End-to-end ``CPlaneCmd`` command-flow tests running all checks unconditionally on
   both the real ``rhino3dm``/OCCT environment and the isolated mock path (restoring
   ``sys.modules`` and ``narwhal3d`` package attributes completely on exit).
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


def _unit(v):
    n = math.sqrt(_dot(v, v))
    return (v[0] / n, v[1] / n, v[2] / n)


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


_NATIVE_EXT_ROOTS = ("OCP", "rhino3dm")


def _is_real_native_ext(key, mod):
    return (
        key.split(".")[0] in _NATIVE_EXT_ROOTS
        and not getattr(mod, "_narwhal_test_stub", False)
    )


def _restore_modules(saved_modules, existing_pkg, saved_pkg_attrs):
    """Restore `sys.modules` and `narwhal3d` package attrs without evicting
    real compiled native extension packages (`OCP`, `rhino3dm`), which cannot
    be re-imported once dropped in the same Python process."""
    for key in list(sys.modules.keys()):
        mod = sys.modules.get(key)
        if _is_real_native_ext(key, mod):
            continue
        if key not in saved_modules:
            sys.modules.pop(key, None)
        elif mod is not saved_modules[key]:
            sys.modules[key] = saved_modules[key]
    if existing_pkg is not None and saved_pkg_attrs is not None:
        existing_pkg.__dict__.clear()
        existing_pkg.__dict__.update(saved_pkg_attrs)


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
        _restore_modules(saved_modules, existing_pkg, saved_pkg_attrs)


def _run_native_and_history_tests():
    print("-- Native pure_core DLL parity & Rust history tests --")
    with _isolated_narwhal_modules() as (_pkg, cplane, native_ops):
        native_ops.reload_binding()

        # 1. 3Point & Rotate host-boundary wiring (portable numeric & refusal matrices
        #    live in native/pure_core/src/cplane_ops.rs::tests::test_10_*).
        p_3pt = native_ops.cplane_from_3point((1, 2, 3), (4, 2, 3), (1, 2, 8))
        check(
            isinstance(p_3pt, cplane.CPlane)
            and _vec_close(p_3pt.zaxis, (0.0, -1.0, 0.0))
            and abs(p_3pt.from_world((1.0, 2.0, 8.0))[2]) < 1e-9,
            "DLL 3Point returns CPlane with wired zaxis and from_world",
        )
        rz = native_ops.cplane_rotate_axis(cplane.WORLD_TOP, (0, 0, 0), (0, 0, 5), 90.0)
        r_ref = native_ops.cplane_rotate_axis_ref(
            cplane.WORLD_TOP, (0, 0, 0), (2, 0, 0), (0, 1, 0), (0, 0, 1)
        )
        check(
            isinstance(rz, cplane.CPlane)
            and isinstance(r_ref, cplane.CPlane)
            and _vec_close(r_ref.zaxis, (0.0, -1.0, 0.0)),
            "DLL Rotate axis and ref return CPlane with wired zaxis",
        )
        for label, call in (
            ("3Point", lambda: native_ops.cplane_from_3point((0, 0, 0), (0, 0, 0), (0, 1, 0))),
            ("Rotate axis", lambda: native_ops.cplane_rotate_axis(cplane.WORLD_TOP, (1, 2, 3), (1, 2, 3), 45.0)),
            (
                "Rotate ref",
                lambda: native_ops.cplane_rotate_axis_ref(
                    cplane.WORLD_TOP, (0, 0, 0), (0, 0, 1), (0, 0, 5), (1, 0, 0)
                ),
            ),
        ):
            raised = False
            try:
                call()
            except ValueError:
                raised = True
            check(raised, f"DLL {label} maps native degenerate refusal to ValueError")

        # 3-5. Host boundary: CPlane object/axis properties, real Through call,
        # and ValueError presentation (numeric differential-frame/Through fixtures live in Rust).
        base = cplane.CPlane((1, 2, 0), (1, 0, 0), (0, 1, 0))
        th = native_ops.cplane_through(base, (9, -5, 6.25))
        check(
            isinstance(th, cplane.CPlane)
            and _is_orthonormal(th)
            and _vec_close(th.origin, (1.0, 2.0, 6.25))
            and _vec_close(th.xaxis, base.xaxis)
            and _vec_close(th.yaxis, base.yaxis)
            and _vec_close(th.zaxis, (0.0, 0.0, 1.0))
            and abs(th.from_world((9, -5, 6.25))[2]) < 1e-9,
            "DLL Through returns orthonormal CPlane object with expected axes",
        )
        s_par = False
        try:
            native_ops.cplane_surface_tangent((0, 0, 0), (1e-5, 0, 0), (2e-5, 0, 0), (0, 0, 0))
        except ValueError:
            s_par = True
        check(s_par, "DLL Surface tangent presents degenerate refusal as ValueError")

        # 5b. Move origin (All=Yes / Origin) preserves orientation to 1e-12 & rejects non-finite
        for label, base_pl in (
            ("Top", cplane.WORLD_TOP),
            ("Front", cplane.WORLD_FRONT),
            ("Right", cplane.WORLD_RIGHT),
        ):
            mv = native_ops.cplane_move_origin(base_pl, (3.0, 4.0, 5.0))
            check(
                _is_orthonormal(mv, tol=1e-12)
                and _vec_close(mv.origin, (3.0, 4.0, 5.0), tol=1e-12)
                and _vec_close(mv.xaxis, base_pl.xaxis, tol=1e-12)
                and _vec_close(mv.yaxis, base_pl.yaxis, tol=1e-12)
                and _vec_close(mv.zaxis, base_pl.zaxis, tol=1e-12),
                f"DLL move_origin moves {label} origin to (3,4,5) keeping axes to 1e-12",
            )
        mv_nan = False
        try:
            native_ops.cplane_move_origin(cplane.WORLD_TOP, (3.0, float("nan"), 5.0))
        except ValueError:
            mv_nan = True
        check(mv_nan, "DLL move_origin refuses non-finite target origin")

        # 6. Missing library refuses explicitly with no Python fallback (frame ops & history)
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
            missing_hist = False
            try:
                cplane.CPlaneHistory(max_entries=4)
            except RuntimeError:
                missing_hist = True
            check(
                missing_hist,
                "Missing native library refuses CPlaneHistory without Python fallback",
            )
            cplane.reload_binding()
            missing_math = False
            try:
                cplane.from_camera((0, 0, -1), (0, 1, 0))
            except cplane.CPlaneCoreUnavailable:
                missing_math = True
            check(
                missing_math,
                "Missing native library raises CPlaneCoreUnavailable for cplane math",
            )
        finally:
            if saved_env is None:
                os.environ.pop("NARWHAL_PURE_CORE", None)
            else:
                os.environ["NARWHAL_PURE_CORE"] = saved_env
            native_ops.reload_binding()
            cplane.reload_binding()

        # 6b. Direct Rust cplane math via narwhal3d/cplane.py
        cam_cases = (
            ("Top", (0, 0, -1), (0, 1, 0), cplane.WORLD_TOP),
            ("Bottom", (0, 0, 1), (0, 1, 0), cplane.WORLD_BOTTOM),
            ("Front", (0, 1, 0), (0, 0, 1), cplane.WORLD_FRONT),
            ("Back", (0, -1, 0), (0, 0, 1), cplane.WORLD_BACK),
            ("Right", (-1, 0, 0), (0, 0, 1), cplane.WORLD_RIGHT),
            ("Left", (1, 0, 0), (0, 0, 1), cplane.WORLD_LEFT),
        )
        cam_ok = all(
            (p := cplane.from_camera(d, u)) is not None
            and p == want
            and _is_orthonormal(p, 1e-15)
            and _dot(_cross(p.xaxis, p.yaxis), p.zaxis) > 0.999999999999999
            for _, d, u, want in cam_cases
        )
        skew = cplane.from_camera((-1.2, 2.3, -1.7), (0.35, -0.15, 1.0), (3.5, -2.25, 7.0))
        d_u = _unit((-1.2, 2.3, -1.7))
        skew_ok = (
            skew is not None
            and _is_orthonormal(skew, 1e-15)
            and _dot(_cross(skew.xaxis, skew.yaxis), (-d_u[0], -d_u[1], -d_u[2])) > 0.999999999999999
            and cplane.from_camera((0, 0, 1), (0, 0, 1)) is None
        )
        check(cam_ok and skew_ok, "DLL cplane.from_camera matches 6 standard views + skewed perspective")

        rp_hit = cplane.ray_plane_intersect((1, 2, 10), (0.5, -1, -2.5), (0, 0, 5), (0, 0, 1))
        rp_par = cplane.ray_plane_intersect((0, 0, 5), (1, 0, 0), (0, 0, 0), (0, 0, 1))
        rp_near_par_toward = cplane.ray_plane_intersect((0, 0, 5), (1, 0, -1e-12), (0, 0, 0), (0, 0, 1))
        rp_beh = cplane.ray_plane_intersect((0, 0, 10), (0, 0, 1), (0, 0, 0), (0, 0, 1))
        check(
            rp_hit is not None
            and _vec_close(rp_hit, (2, 0, 5), 1e-12)
            and rp_par is None
            and rp_near_par_toward is None
            and rp_beh is None,
            "DLL cplane.ray_plane_intersect handles hit, parallel/near-parallel miss, and behind-origin miss",
        )

        ra_pt = cplane.ray_axis_point((0, -20, 7), (0, 1, 0), (0, 0, 0), (0, 0, 1))
        ra_par = cplane.ray_axis_point((1, 0, 0), (0, 0, 2), (0, 0, 0), (0, 0, 1))
        check(
            ra_pt is not None and _vec_close(ra_pt, (0, 0, 7), 1e-12) and ra_par is None,
            "DLL cplane.ray_axis_point handles skew-line closest approach and parallel miss",
        )

        wp = (-12.5, 7.25, 3.125)
        rt_ok = (
            _vec_close(skew.to_world(*skew.from_world(wp)), wp, 1e-12)
            and _vec_close(
                skew.moved_to((0, 0, 0)).from_world(skew.vector_to_world(2.0, -3.0, 4.0)),
                (2.0, -3.0, 4.0),
                1e-12,
            )
            and _vec_close(cplane.WORLD_TOP.elevated(3.5).origin, (0, 0, 3.5), 1e-12)
        )
        check(rt_ok, "DLL cplane to_world/from_world/vector_to_world/elevated round-trip within 1e-12")

        # 7. Host boundary: Python CPlaneHistory native handle lifecycle & CPlane conversion
        hist = cplane.CPlaneHistory(max_entries=3)
        try:
            hist.record("vpA", cplane.WORLD_TOP, cplane.WORLD_FRONT)
            undone = hist.undo("vpA", cplane.WORLD_FRONT)
            check(
                isinstance(undone, cplane.CPlane) and undone == cplane.WORLD_TOP,
                "CPlaneHistory host boundary converts Rust undo frame back to CPlane",
            )
        finally:
            hist.close()


def _run_located_face_test():
    print("-- Located-face occt_backend.nearest_face_frame regression test --")
    saved_modules = dict(sys.modules)
    existing_pkg = sys.modules.get("narwhal3d")
    saved_pkg_attrs = dict(existing_pkg.__dict__) if existing_pkg is not None else None
    try:
        try:
            import OCP  # noqa: F401
            has_ocp = True
        except ModuleNotFoundError:
            has_ocp = False

        if has_ocp:
            from narwhal3d.kernel import occt_backend as occt
            from OCP.TopLoc import TopLoc_Location
            from OCP.gp import gp_Trsf, gp_Vec

            cyl = occt.from_recipe({"kind": "cylinder", "radius": 2.0, "height": 5.0})
            trsf = gp_Trsf()
            trsf.SetTranslation(gp_Vec(100.0, 0.0, 0.0))
            moved = cyl.Moved(TopLoc_Location(trsf))
            res = occt.nearest_face_frame(moved, (105.0, 0.0, 2.5))
            check(res is not None, "Located cylinder nearest_face_frame returns a frame")
            if res is not None:
                foot, _du, _dv, normal = res
                n_hat = _unit(normal)
                check(
                    _vec_close(foot, (102.0, 0.0, 2.5), tol=1e-6)
                    and _vec_close(n_hat, (1.0, 0.0, 0.0), tol=1e-6),
                    f"Located cylinder (+100 X) pick (105,0,2.5) -> foot (102,0,2.5), normal +X (got {foot}, {n_hat})",
                )
            return

        # Mock OCP verifying `BRep_Tool.Surface_s(face)` is NOT double-transformed.
        class _GpPnt:
            def __init__(self, x=0.0, y=0.0, z=0.0):
                self._x, self._y, self._z = float(x), float(y), float(z)

            def X(self):
                return self._x

            def Y(self):
                return self._y

            def Z(self):
                return self._z

            def SetCoord(self, x, y, z):
                self._x, self._y, self._z = float(x), float(y), float(z)

            def Transformed(self, trsf):
                return _GpPnt(self._x + trsf.dx, self._y + trsf.dy, self._z + trsf.dz)

        class _GpVec:
            def __init__(self, x=0.0, y=0.0, z=0.0):
                self._x, self._y, self._z = float(x), float(y), float(z)

            def X(self):
                return self._x

            def Y(self):
                return self._y

            def Z(self):
                return self._z

            def SetCoord(self, x, y, z):
                self._x, self._y, self._z = float(x), float(y), float(z)

            def Crossed(self, other):
                return _GpVec(*_cross((self._x, self._y, self._z), (other._x, other._y, other._z)))

            def Reverse(self):
                self._x, self._y, self._z = -self._x, -self._y, -self._z

        class _Trsf:
            def __init__(self, dx, dy, dz):
                self.dx, self.dy, self.dz = dx, dy, dz

            def Inverted(self):
                return _Trsf(-self.dx, -self.dy, -self.dz)

        class _Loc:
            def __init__(self, dx):
                self._dx = dx

            def IsIdentity(self):
                return self._dx == 0.0

            def Transformation(self):
                return _Trsf(self._dx, 0.0, 0.0)

        class _LocatedCylinderFace:
            # Cylinder r=2, h=5, translated +100 X.
            def __init__(self):
                self.cx, self.r = 100.0, 2.0

            def Location(self):
                return _Loc(100.0)

            def Orientation(self):
                return 0

        class _LocatedCylinderSurface:
            # Mirrors OCCT `BRep_Tool.Surface_s(face)` which ALREADY includes `face.Location()`.
            def __init__(self, cx, r):
                self.cx, self.r = cx, r

        class _ShapeAnalysisSurface:
            def __init__(self, surf):
                self._surf = surf

            def ValueOfUV(self, pnt, _tol):
                ang = math.atan2(pnt.Y(), pnt.X() - self._surf.cx)
                return _GpPnt(ang, pnt.Z(), 0.0)

        class _BRepAdaptorSurface:
            def __init__(self, face):
                self._face = face

            def D1(self, u, v, pnt, d1u, d1v):
                c, s = math.cos(u), math.sin(u)
                pnt.SetCoord(self._face.cx + self._face.r * c, self._face.r * s, v)
                d1u.SetCoord(-self._face.r * s, self._face.r * c, 0.0)
                d1v.SetCoord(0.0, 0.0, 1.0)

        class _Dist:
            def __init__(self, vertex, face):
                self._vx, self._vy, self._vz = vertex
                self._face = face

            def IsDone(self):
                return True

            def NbSolution(self):
                return 1

            def Value(self):
                return abs(math.hypot(self._vx - self._face.cx, self._vy) - self._face.r)

            def PointOnShape2(self, _idx):
                ang = math.atan2(self._vy, self._vx - self._face.cx)
                return _GpPnt(
                    self._face.cx + self._face.r * math.cos(ang),
                    self._face.r * math.sin(ang),
                    self._vz,
                )

        ocp_root = types.ModuleType("OCP")
        ocp_root._narwhal_test_stub = True
        sys.modules["OCP"] = ocp_root
        for sub, attrs in (
            ("OCP.BRep", {
                "BRep_Tool": types.SimpleNamespace(
                    Tolerance_s=lambda _f: 1e-7,
                    Surface_s=lambda f: _LocatedCylinderSurface(f.cx, f.r),
                )
            }),
            ("OCP.BRepAdaptor", {"BRepAdaptor_Surface": _BRepAdaptorSurface}),
            ("OCP.BRepBuilderAPI", {
                "BRepBuilderAPI_MakeVertex": lambda p: types.SimpleNamespace(
                    Vertex=lambda: (p.X(), p.Y(), p.Z())
                )
            }),
            ("OCP.BRepExtrema", {"BRepExtrema_DistShapeShape": _Dist}),
            ("OCP.ShapeAnalysis", {"ShapeAnalysis_Surface": _ShapeAnalysisSurface}),
            ("OCP.TopAbs", {"TopAbs_REVERSED": 1}),
            ("OCP.gp", {"gp_Pnt": _GpPnt, "gp_Vec": _GpVec}),
        ):
            m = types.ModuleType(sub)
            m._narwhal_test_stub = True
            for k, v in attrs.items():
                setattr(m, k, v)
            sys.modules[sub] = m

        if "narwhal3d" not in sys.modules:
            pkg = types.ModuleType("narwhal3d")
            pkg.__path__ = [str(ROOT / "narwhal3d")]
            sys.modules["narwhal3d"] = pkg
        if "narwhal3d.kernel" not in sys.modules:
            kpkg = types.ModuleType("narwhal3d.kernel")
            kpkg.__path__ = [str(ROOT / "narwhal3d/kernel")]
            kpkg.KernelError = RuntimeError
            kpkg.ANALYTIC = "analytic"
            kpkg.MESH_DERIVED = "mesh_derived"
            sys.modules["narwhal3d.kernel"] = kpkg

        occt = _load_direct("narwhal3d.kernel.occt_backend", "narwhal3d/kernel/occt_backend.py")
        occt._need = lambda: None
        face = _LocatedCylinderFace()
        occt.unique_faces = lambda _shape: [face]
        res = occt.nearest_face_frame(face, (105.0, 0.0, 2.5))
        check(res is not None, "Located cylinder nearest_face_frame returns a frame")
        if res is not None:
            foot, _du, _dv, normal = res
            n_hat = _unit(normal)
            check(
                _vec_close(foot, (102.0, 0.0, 2.5), tol=1e-6)
                and _vec_close(n_hat, (1.0, 0.0, 0.0), tol=1e-6),
                f"Located cylinder (+100 X) pick (105,0,2.5) -> foot (102,0,2.5), normal +X (got {foot}, {n_hat})",
            )
    finally:
        _restore_modules(saved_modules, existing_pkg, saved_pkg_attrs)


@contextmanager
def _isolated_commands_env():
    """Yield `(commands, cplane, helpers, has_r3)` using real `rhino3dm`/OCCT if installed,
    or isolated mock modules if `rhino3dm` is absent. Always restores `sys.modules`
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
            import rhino3dm as r3
            if "narwhal3d" not in sys.modules:
                pkg = types.ModuleType("narwhal3d")
                pkg.__path__ = [str(ROOT / "narwhal3d")]
                sys.modules["narwhal3d"] = pkg
            cplane = _load_direct("narwhal3d.cplane", "narwhal3d/cplane.py")
            commands = _load_direct("narwhal3d.commands", "narwhal3d/commands.py")
            bridge = sys.modules["narwhal3d.bridge"]
            from narwhal3d import kernel

            def _make_single_facet_triangulated_proxy(z_val=1.0):
                mesh = r3.Mesh()
                mesh.Vertices.Add(0.0, 0.0, z_val)
                mesh.Vertices.Add(2.0, 0.0, z_val)
                mesh.Vertices.Add(2.0, 2.0, z_val)
                mesh.Vertices.Add(0.0, 2.0, z_val)
                mesh.Faces.AddFace(0, 1, 2, 3)
                brep = r3.Brep.CreateFromMesh(mesh, False)
                brep.SetUserString(kernel.DOCUMENT_FORM_KEY, "triangulated")
                return brep

            def make_line(a, b):
                return bridge.make_line(a, b)

            def make_planar_curve():
                return bridge.make_polyline(
                    [(2, 0, 5), (0, 2, 5), (-2, 0, 5)], degree=1, closed=True
                )

            def make_circle_xy():
                return bridge.make_circle((0, 0, 5), 3.0)

            def make_plane_srf():
                pl = r3.Plane(
                    r3.Point3d(0, 0, 5),
                    r3.Vector3d(1, 0, 0),
                    r3.Vector3d(0, 1, 0),
                )
                return r3.PlaneSurface(pl, r3.Interval(0, 10), r3.Interval(0, 10))

            def make_curved_srf():
                return bridge.make_sphere((0, 0, 0), 3.0).Faces[0].ToNurbsSurface()

            def make_triangulated_with_master():
                occt = bridge._occt()
                # Proxy sits at z=1 while exact OCCT box master has top face at z=7,
                # so bypassing `master_of` fails loudly.
                proxy = _make_single_facet_triangulated_proxy(z_val=1.0)
                master = occt.from_recipe({"kind": "box", "dx": 4.0, "dy": 4.0, "dz": 7.0})
                kernel.register_master(proxy, master)
                return proxy

            def make_triangulated_without_master():
                return _make_single_facet_triangulated_proxy(z_val=1.0)

            def make_triangulated_nonplanar_master():
                occt = bridge._occt()
                proxy = _make_single_facet_triangulated_proxy(z_val=1.0)
                master = occt.from_recipe({"kind": "cylinder", "radius": 2.0, "height": 5.0})
                kernel.register_master(proxy, master)
                return proxy

            def make_trimmed_brep():
                outer = bridge.make_circle((0, 0, 5), 5.0)
                inner = bridge.make_circle((0, 0, 5), 2.0)
                return bridge.make_planar_srf([outer, inner])[0]

            def make_point(xyz):
                return r3.Point(r3.Point3d(*xyz))

            def make_nonplanar():
                return bridge.make_box((0, 0, 0), (2, 2, 0), 2)

            class _Helpers:
                line = staticmethod(make_line)
                planar_curve_xy = staticmethod(make_planar_curve)
                circle_xy = staticmethod(make_circle_xy)
                plane_surface = staticmethod(make_plane_srf)
                curved_surface = staticmethod(make_curved_srf)
                triangulated_with_master = staticmethod(make_triangulated_with_master)
                triangulated_without_master = staticmethod(make_triangulated_without_master)
                triangulated_nonplanar_master = staticmethod(make_triangulated_nonplanar_master)
                trimmed_brep = staticmethod(make_trimmed_brep)
                point = staticmethod(make_point)
                nonplanar = staticmethod(make_nonplanar)

            yield commands, cplane, _Helpers, True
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
        r3._narwhal_test_stub = True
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

        for pure_mod in ("gumball", "osnap", "grid_settings", "divide"):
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

        yield commands, cplane, _Helpers, False
    finally:
        _restore_modules(saved_modules, existing_pkg, saved_pkg_attrs)


def _run_command_tests():
    print("-- CPlaneCmd end-to-end command option tests --")
    with _isolated_commands_env() as (commands, cplane, helpers, has_r3):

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

            def all_viewport_cplanes(self):
                if self.reject_set:
                    return []
                return list(self.planes.items())

            def set_all_cplane_origins(self, origin):
                if self.reject_set or not self.planes:
                    return []
                ops = commands.CPlaneCmd._native_cplane_ops()
                updates = [
                    (key, prev, ops.cplane_move_origin(prev, origin))
                    for key, prev in self.planes.items()
                ]
                for key, _prev, nxt in updates:
                    self.planes[key] = nxt
                return updates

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

        # 1. Exact prompt & World identity & All=Yes toggle acceptance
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
            and m_all == "All=Yes"
            and cmd.opt["All"] is True
            and "All=Yes" in cmd.prompt
            and ctx.active_cplane() == cplane.WORLD_TOP,
            "CPlane prompt matches measured contract and All=Yes toggles on without premature change",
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
            d_u1 and ctx.active_cplane() == cplane.WORLD_TOP,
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
            d_u_empty and "Undo" in (m_u_empty or "") and ctx.active_cplane() == cplane.WORLD_TOP,
            "CPlane Undo on empty stack reports nothing to Undo cleanly",
        )

        # 3. Rotate (reference two-point axis + typed angle, offset axis, and two reference points)
        ctx_rot = _MockCtx(cplane.WORLD_TOP)
        cmd_rot, _, _ = drive(["Rotate"], ctx_rot)
        check(
            "Start of rotation axis" in cmd_rot.prompt,
            f"CPlane Rotate prompts for start of rotation axis (got {cmd_rot.prompt!r})",
        )
        _, m_rz, d_rz = drive(["Rotate", "0,0,0", "0,0,5", "90"], ctx_rot)
        check(
            d_rz and m_rz is None
            and _vec_close(ctx_rot.active_cplane().origin, (0, 0, 0))
            and _vec_close(ctx_rot.active_cplane().xaxis, (0, 1, 0))
            and _vec_close(ctx_rot.active_cplane().yaxis, (-1, 0, 0)),
            "CPlane Rotate about two-point Z axis by 90 deg rotates X->Y, Y->-X",
        )
        ctx_off = _MockCtx(cplane.WORLD_TOP)
        _, m_off, d_off = drive(["Rotate", "10,0,0", "10,0,1", "90"], ctx_off)
        check(
            d_off and m_off is None
            and _vec_close(ctx_off.active_cplane().origin, (10, -10, 0))
            and _vec_close(ctx_off.active_cplane().xaxis, (0, 1, 0)),
            "CPlane Rotate about offset two-point axis rigidly moves CPlane origin",
        )
        ctx_ref = _MockCtx(cplane.WORLD_TOP)
        _, m_ref, d_ref = drive(["Rotate", "0,0,0", "2,0,0", "0,1,0", "0,0,1"], ctx_ref)
        check(
            d_ref and m_ref is None
            and _vec_close(ctx_ref.active_cplane().yaxis, (0, 0, 1))
            and _vec_close(ctx_ref.active_cplane().zaxis, (0, -1, 0)),
            "CPlane Rotate with two reference points about +X matches Front orientation",
        )
        ctx_rbad = _MockCtx(cplane.WORLD_TOP)
        _, m_rbad, d_rbad = drive(["Rotate", "1,1,1", "1,1,1", "90"], ctx_rbad)
        check(
            d_rbad and "Rotate" in (m_rbad or "") and ctx_rbad.active_cplane() == cplane.WORLD_TOP,
            "CPlane Rotate refuses coincident axis endpoints without changing CPlane",
        )
        _, m_rbad2, d_rbad2 = drive(["Rotate", "0,0,0", "0,0,1", "0,0,5", "1,0,0"], ctx_rbad)
        check(
            d_rbad2 and "Rotate" in (m_rbad2 or "") and ctx_rbad.active_cplane() == cplane.WORLD_TOP,
            "CPlane Rotate refuses reference point on axis without changing CPlane",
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

        # 7. Object (planar surface, point, planar curve, circle center, non-planar refusal)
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
        ctx_obj.add("CIR", helpers.circle_xy())
        _, m_cir, d_cir = drive(["Object", "CIR"], ctx_obj)
        check(
            d_cir and m_cir is None
            and _vec_close(ctx_obj.active_cplane().origin, (0, 0, 5))
            and _vec_close(ctx_obj.active_cplane().zaxis, (0, 0, 1)),
            "CPlane Object uses circle center (0,0,5) via direct TryGetCircle",
        )
        ctx_obj.add("CURVED", helpers.curved_surface())
        before_cs = ctx_obj.active_cplane()
        _, m_cs, d_cs = drive(["Object", "CURVED"], ctx_obj)
        check(
            d_cs and "not implemented yet" in (m_cs or "") and ctx_obj.active_cplane() == before_cs,
            "CPlane Object refuses non-planar surface as not implemented yet",
        )

        # Unconditional exact-master, triangulated-proxy, and trimmed-Brep checks
        ctx_tri = _MockCtx(cplane.WORLD_TOP)
        ctx_tri.add("TRI_M", helpers.triangulated_with_master())
        ctx_tri.add("TRI_NO", helpers.triangulated_without_master())
        _, m_tm, d_tm = drive(["Surface", "TRI_M", "1,2,10"], ctx_tri)
        check(
            d_tm and m_tm is None
            and _vec_close(ctx_tri.active_cplane().origin, (1, 2, 7), tol=1e-6)
            and _vec_close(ctx_tri.active_cplane().zaxis, (0, 0, 1), tol=1e-6),
            "CPlane Surface evaluates exact master (z=7) when Brep is triangulated proxy (z=1)",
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
            d_onp_m
            and "not implemented yet" in (m_onp_m or "")
            and ctx_tri.active_cplane() == before_tno,
            "CPlane Object refuses non-planar master-backed proxy without leaking proxy facet",
        )
        ctx_trim = _MockCtx(cplane.WORLD_TOP)
        ctx_trim.add("TRIM", helpers.trimmed_brep())
        before_trim = ctx_trim.active_cplane()
        if has_r3:
            # Real holed planar face (outer r=5, inner hole r=2 at z=5): picking hole center
            # (0,0,5) in a fresh world-XY context must land on the hole rim (radius 2),
            # proving trim-aware evaluation.
            _, m_trim, d_trim = drive(["Surface", "TRIM", "0,0,5"], ctx_trim)
            trim_pl = ctx_trim.active_cplane()
            rim_r = math.hypot(trim_pl.origin[0], trim_pl.origin[1])
            check(
                d_trim and m_trim is None
                and abs(rim_r - 2.0) < 1e-4
                and abs(trim_pl.origin[2] - 5.0) < 1e-6
                and abs(abs(trim_pl.zaxis[2]) - 1.0) < 1e-6,
                f"CPlane Surface on holed planar face snaps hole-center pick to r=2 rim (got r={rim_r:.4f})",
            )
        else:
            _, m_trim, d_trim = drive(["Surface", "TRIM", "2,2,10"], ctx_trim)
            check(
                d_trim and "trimmed Brep" in (m_trim or "") and ctx_trim.active_cplane() == before_trim,
                "CPlane Surface refuses trimmed Brep face when OCCT trim evaluator is unavailable",
            )

        before_np = ctx_obj.active_cplane()
        _, m_onp, d_onp = drive(["Object", "NP"], ctx_obj)
        check(
            d_onp and "not implemented yet" in (m_onp or "") and ctx_obj.active_cplane() == before_np,
            "CPlane Object explicitly refuses non-planar solid/polysurface as not implemented yet",
        )

        # Curve step-0 exact option precedence vs non-option object names
        ctx_prec = _MockCtx(cplane.WORLD_TOP)
        ctx_prec.add("Undo", helpers.line((0, 0, 0), (10, 0, 0)))
        ctx_prec.add("Rail", helpers.line((0, 0, 2), (0, 10, 2)))
        drive(["World", "Front"], ctx_prec)
        _, m_prec_u, d_prec_u = drive(["Curve", "Undo"], ctx_prec)
        check(
            d_prec_u and "restored" in (m_prec_u or "") and ctx_prec.active_cplane() == cplane.WORLD_TOP,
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

        # Degenerate surface point (e.g. cone apex / sphere pole with zero normal/du)
        class _DegenerateSurface:
            class _Dom:
                T0 = 0.0
                T1 = 1.0

            class _Vec:
                def __init__(self, x, y, z):
                    self.X, self.Y, self.Z = float(x), float(y), float(z)

            def Domain(self, _dir):
                return self._Dom()

            def ClosestPoint(self, _pt):
                return (True, 0.0, 0.0)

            def PointAt(self, _u, _v):
                return self._Vec(0.0, 0.0, 5.0)

            def NormalAt(self, _u, _v):
                return self._Vec(0.0, 0.0, 0.0)

        ctx_deg = _MockCtx(cplane.WORLD_TOP)
        ctx_deg.add("APEX", _DegenerateSurface())
        _, m_deg, d_deg = drive(["Surface", "APEX", "0,0,5"], ctx_deg)
        check(
            d_deg
            and "degenerate" in (m_deg or "").lower()
            and ctx_deg.active_cplane() == cplane.WORLD_TOP,
            "CPlane Surface refuses degenerate surface point (zero-length normal/du) without calling Rust",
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
            d_nv and "View" in (m_nv or "") and ctx_noview.active_cplane() == cplane.WORLD_TOP,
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
            d_ngb and "Gumball" in (m_ngb or "") and ctx_nogb.active_cplane() == cplane.WORLD_TOP,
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
            ctx_multi.planes["Front"] == cplane.WORLD_FRONT
            and _vec_close(ctx_multi.planes["Top"].origin, (1, 0, 0)),
            "CPlane Undo in Front viewport does not alter Top viewport",
        )

        # 11. NamedCPlane Restore shares Rust CPlaneHistory with CPlane Undo/Redo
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
        undone_to_front = ctx_ncp.active_cplane() == cplane.WORLD_FRONT
        _, m_nredo, d_nredo = drive(["Redo"], ctx_ncp)  # must restore SavedTop, not Right
        check(
            d_nr and restored_plane == cplane.WORLD_TOP
            and d_nr_empty and "nothing to Redo" in (m_nr_empty or "")
            and d_nu and undone_to_front
            and d_nredo and ctx_ncp.active_cplane() == cplane.WORLD_TOP,
            "NamedCPlane Restore records in shared Rust CPlaneHistory, clears stale Redo, and Undo restores Front",
        )

        # 12. Issue #509: CPlane All=Yes moves origin across all 4 standard viewports
        std_frames = {
            "Top": cplane.WORLD_TOP,
            "Front": cplane.WORLD_FRONT,
            "Right": cplane.WORLD_RIGHT,
            "Perspective": cplane.WORLD_TOP,
        }
        ctx_all = _MockCtx(cplane.WORLD_TOP, vp="Perspective")
        ctx_all.planes = dict(std_frames)
        _, m_all_yes, d_all_yes = drive(["All=Yes", "3,4,5"], ctx_all)
        all_ok = d_all_yes and m_all_yes is None
        for vp_name, orig_frame in std_frames.items():
            got = ctx_all.planes[vp_name]
            all_ok = (
                all_ok
                and _is_orthonormal(got, tol=1e-12)
                and _vec_close(got.origin, (3.0, 4.0, 5.0), tol=1e-12)
                and _vec_close(got.xaxis, orig_frame.xaxis, tol=1e-12)
                and _vec_close(got.yaxis, orig_frame.yaxis, tol=1e-12)
                and _vec_close(got.zaxis, orig_frame.zaxis, tol=1e-12)
            )
        check(
            all_ok,
            "CPlane All=Yes moves all 4 standard viewports' origins to (3,4,5) preserving axes to 1e-12",
        )

        # Per-viewport Undo after All=Yes restores that viewport without altering others
        ctx_all.vp = "Front"
        _, m_all_undo, d_all_undo = drive(["Undo"], ctx_all)
        check(
            d_all_undo
            and _vec_close(ctx_all.planes["Front"].origin, (0.0, 0.0, 0.0), tol=1e-12)
            and _vec_close(ctx_all.planes["Front"].xaxis, cplane.WORLD_FRONT.xaxis, tol=1e-12)
            and _vec_close(ctx_all.planes["Front"].yaxis, cplane.WORLD_FRONT.yaxis, tol=1e-12)
            and _vec_close(ctx_all.planes["Top"].origin, (3.0, 4.0, 5.0), tol=1e-12)
            and _vec_close(ctx_all.planes["Right"].origin, (3.0, 4.0, 5.0), tol=1e-12)
            and _vec_close(ctx_all.planes["Perspective"].origin, (3.0, 4.0, 5.0), tol=1e-12),
            "CPlane Undo in Front after All=Yes restores Front only while other viewports keep (3,4,5)",
        )

        # All=No moves ONLY the active viewport
        ctx_single = _MockCtx(cplane.WORLD_TOP, vp="Perspective")
        ctx_single.planes = dict(std_frames)
        _, m_no, d_no = drive(["All=No", "3,4,5"], ctx_single)
        check(
            d_no and m_no is None
            and _vec_close(ctx_single.planes["Perspective"].origin, (3.0, 4.0, 5.0), tol=1e-12)
            and _vec_close(ctx_single.planes["Top"].origin, (0.0, 0.0, 0.0), tol=1e-12)
            and _vec_close(ctx_single.planes["Front"].origin, (0.0, 0.0, 0.0), tol=1e-12)
            and _vec_close(ctx_single.planes["Right"].origin, (0.0, 0.0, 0.0), tol=1e-12),
            "CPlane All=No moves only the active viewport origin",
        )

        # Headless (no viewport) with All=Yes reports no viewport and claims nothing
        ctx_headless = _MockCtx(cplane.WORLD_TOP, vp="Perspective")
        ctx_headless.planes = dict(std_frames)
        ctx_headless.reject_set = True
        _, m_hl, d_hl = drive(["All=Yes", "3,4,5"], ctx_headless)
        check(
            d_hl and "no active viewport" in (m_hl or "")
            and all(ctx_headless.planes[k] == v for k, v in std_frames.items()),
            "CPlane All=Yes headless refuses with no active viewport and changes nothing",
        )

        # All=Yes combined with unimplemented modes (Rotate, Through, Object) refuses by name
        ctx_modes = _MockCtx(cplane.WORLD_TOP, vp="Perspective")
        ctx_modes.planes = dict(std_frames)
        for mode_name in ("Rotate", "Through", "Object"):
            _, m_mode, d_mode = drive(["All=Yes", mode_name], ctx_modes)
            check(
                d_mode
                and "All=Yes" in (m_mode or "")
                and mode_name in (m_mode or "")
                and all(ctx_modes.planes[k] == v for k, v in std_frames.items()),
                f"CPlane All=Yes combined with {mode_name} refuses by name and changes nothing",
            )

        # 13. Real NarwhalContext.all_viewport_cplanes / set_all_cplane_origins
        # with stubbed narwhal3d.ui (2+ panes, live-pane filtering, error propagation, headless)
        pkg = sys.modules["narwhal3d"]
        had_ui_mod = "narwhal3d.ui" in sys.modules
        saved_ui_mod = sys.modules.get("narwhal3d.ui")
        had_ui_attr = hasattr(pkg, "ui")
        saved_ui_attr = getattr(pkg, "ui", None)
        try:
            panes = {
                "Top": cplane.WORLD_TOP,
                "Front": cplane.WORLD_FRONT,
                "Right": cplane.WORLD_RIGHT,
            }
            live_keys = {"Top", "Front", "Right"}
            ui_stub = types.ModuleType("narwhal3d.ui")
            ui_stub.active_cplane = lambda: panes["Top"]
            ui_stub.active_pane_key = lambda: "Top"
            ui_stub.all_viewport_cplanes = lambda: list(panes.items())

            def _stub_set_all(new_planes):
                applied = []
                for k, pl in new_planes.items():
                    if k in live_keys and pl is not None:
                        panes[k] = pl
                        applied.append(k)
                return applied

            ui_stub.set_all_cplanes = _stub_set_all
            sys.modules["narwhal3d.ui"] = ui_stub
            pkg.ui = ui_stub

            class _HeadlessModel:
                # A plain class (not SimpleNamespace): selection state keys a
                # WeakKeyDictionary by the model, so it must be weak-referenceable.
                def _mirror_event(self, *_a, **_k):
                    return None

            def _new_real_ctx():
                # The production constructor, with its real UndoStack.
                return commands.NarwhalContext(_HeadlessModel())

            real_ctx = _new_real_ctx()
            _, m_real, d_real = drive(["All=Yes", "3,4,5"], real_ctx)
            hist_real = commands.CPlaneCmd._history(real_ctx)
            real_ok = d_real and m_real is None
            for k, orig in (("Top", cplane.WORLD_TOP), ("Front", cplane.WORLD_FRONT), ("Right", cplane.WORLD_RIGHT)):
                got = panes[k]
                real_ok = (
                    real_ok
                    and _vec_close(got.origin, (3.0, 4.0, 5.0), tol=1e-12)
                    and _vec_close(got.xaxis, orig.xaxis, tol=1e-12)
                    and _vec_close(got.yaxis, orig.yaxis, tol=1e-12)
                    and hist_real.peek_undo(k) is not None
                )
            check(
                real_ok,
                "Real NarwhalContext.set_all_cplane_origins updates all 3 stubbed ui panes and records history",
            )

            # Non-live pane skipped by ui.set_all_cplanes is excluded from updates and history
            panes["Closed"] = cplane.WORLD_TOP
            real_ctx2 = _new_real_ctx()
            updates_live = real_ctx2.set_all_cplane_origins((7.0, 8.0, 9.0))
            updated_keys = [k for k, _p, _n in updates_live]
            _, m_live, d_live = drive(["All=Yes", "10,11,12"], real_ctx2)
            hist_live = commands.CPlaneCmd._history(real_ctx2)
            check(
                updated_keys == ["Top", "Front", "Right"]
                and "Closed" not in updated_keys
                and d_live and m_live is None
                and _vec_close(panes["Closed"].origin, (0.0, 0.0, 0.0), tol=1e-12)
                and hist_live.peek_undo("Closed") is None
                and hist_live.peek_undo("Front") is not None,
                "Non-live pane skipped by ui.set_all_cplanes is excluded from updates and history",
            )
            panes.pop("Closed", None)

            # Real Rust error propagates (never swallowed as [] / 'no active viewport')
            rust_err_raised = False
            try:
                real_ctx.set_all_cplane_origins((float("nan"), 0.0, 0.0))
            except ValueError:
                rust_err_raised = True
            check(
                rust_err_raised,
                "Real NarwhalContext.set_all_cplane_origins propagates Rust ValueError instead of returning []",
            )

            # Real ui errors propagate (never swallowed as [] / 'no active viewport')
            def _boom_query():
                raise RuntimeError("ui query boom")

            def _boom_apply(_planes):
                raise RuntimeError("ui apply boom")

            ui_stub.all_viewport_cplanes = _boom_query
            query_err_ok = False
            try:
                real_ctx.all_viewport_cplanes()
            except RuntimeError as exc:
                query_err_ok = "ui query boom" in str(exc)
            _, m_qerr, d_qerr = drive(["All=Yes", "1,2,3"], real_ctx)
            check(
                query_err_ok
                and d_qerr
                and "ui query boom" in (m_qerr or "")
                and "no active viewport" not in (m_qerr or ""),
                "Real ui.all_viewport_cplanes error propagates and is not reported as no active viewport",
            )

            ui_stub.all_viewport_cplanes = lambda: list(panes.items())
            ui_stub.set_all_cplanes = _boom_apply
            apply_err_ok = False
            try:
                real_ctx.set_all_cplane_origins((1.0, 2.0, 3.0))
            except RuntimeError as exc:
                apply_err_ok = "ui apply boom" in str(exc)
            _, m_aerr, d_aerr = drive(["All=Yes", "1,2,3"], real_ctx)
            check(
                apply_err_ok
                and d_aerr
                and "ui apply boom" in (m_aerr or "")
                and "no active viewport" not in (m_aerr or ""),
                "Real ui.set_all_cplanes error propagates and is not reported as no active viewport",
            )

            # True headless case: ui reports no viewports -> [] and 'no active viewport'
            ui_stub.all_viewport_cplanes = lambda: []
            ui_stub.set_all_cplanes = _stub_set_all
            _, m_empty, d_empty = drive(["All=Yes", "1,2,3"], real_ctx)
            check(
                real_ctx.all_viewport_cplanes() == []
                and real_ctx.set_all_cplane_origins((1.0, 2.0, 3.0)) == []
                and d_empty
                and "no active viewport" in (m_empty or ""),
                "True headless case (no live viewports) returns [] and reports no active viewport",
            )
        finally:
            if had_ui_mod:
                sys.modules["narwhal3d.ui"] = saved_ui_mod
            else:
                sys.modules.pop("narwhal3d.ui", None)
            if had_ui_attr:
                pkg.ui = saved_ui_attr
            elif hasattr(pkg, "ui"):
                delattr(pkg, "ui")

        # 13. PlanCmd (#359): parallel plan view aligned to active CPlane, view-only
        class _FakeR3D:
            def __init__(self, rot, loc, persp, dist):
                self.view_rotation = rot
                self.view_location = loc
                self.view_perspective = persp
                self.view_distance = dist

        class _FakeArea:
            type = "VIEW_3D"

            def __init__(self, r3d):
                self.spaces = types.SimpleNamespace(active=types.SimpleNamespace(region_3d=r3d))
                self.redraws = 0

            def tag_redraw(self):
                self.redraws += 1

        def _quat_rot(q, v):
            w, qx, qy, qz = q
            vx, vy, vz = v
            tx = 2.0 * (qy * vz - qz * vy)
            ty = 2.0 * (qz * vx - qx * vz)
            tz = 2.0 * (qx * vy - qy * vx)
            return (
                vx + w * tx + (qy * tz - qz * ty),
                vy + w * ty + (qz * tx - qx * tz),
                vz + w * tz + (qx * ty - qy * tx),
            )

        VIEW_PERSP = (0.836518, 0.482962, 0.129406, 0.224139)
        VIEW_RIGHT = (0.5, 0.5, 0.5, 0.5)
        VIEW_TOP = (1.0, 0.0, 0.0, 0.0)
        plan_proto = commands.COMMANDS.get("plan")
        check(
            plan_proto is not None and plan_proto.records_undo is False,
            "Plan is registered in COMMANDS with records_undo=False",
        )

        saved_ui = sys.modules.get("narwhal3d.ui")
        saved_pkg_ui = getattr(sys.modules["narwhal3d"], "ui", None)
        try:
            active_r3d = _FakeR3D(VIEW_PERSP, (12.0, -3.0, 4.0), "PERSP", 88.5)
            other_r3d = _FakeR3D(VIEW_RIGHT, (1.0, 2.0, 3.0), "ORTHO", 31.494)
            active_area = _FakeArea(active_r3d)
            other_area = _FakeArea(other_r3d)
            fake_ui = types.ModuleType("narwhal3d.ui")
            fake_ui.active_pane_area = lambda: active_area
            sys.modules["narwhal3d.ui"] = fake_ui
            setattr(sys.modules["narwhal3d"], "ui", fake_ui)

            # (a) World CPlane in a PERSP pane -> ORTHO, Top rotation, zoom kept, other pane untouched
            ctx_plan = _MockCtx(cplane.WORLD_TOP)
            msg_p1, done_p1 = type(plan_proto)().execute(ctx_plan)
            check(
                done_p1
                and active_r3d.view_perspective == "ORTHO"
                and all(abs(a - b) < 1e-9 for a, b in zip(active_r3d.view_rotation, VIEW_TOP))
                and _vec_close(active_r3d.view_location, (0.0, 0.0, 0.0))
                and abs(active_r3d.view_distance - 88.5) < 1e-12
                and active_area.redraws == 1
                and other_r3d.view_rotation == VIEW_RIGHT
                and other_r3d.view_location == (1.0, 2.0, 3.0)
                and other_r3d.view_perspective == "ORTHO"
                and other_area.redraws == 0,
                f"Plan on World CPlane switches PERSP -> ORTHO Top, preserves zoom & other panes ({msg_p1!r})",
            )

            # (b) CPlane rotated 90 deg about world X (Front-like): dir == -zaxis, up == yaxis
            front_plane = cplane.CPlane((0.0, 0.0, 0.0), (1.0, 0.0, 0.0), (0.0, 0.0, 1.0))
            ctx_front = _MockCtx(front_plane)
            active_r3d.view_perspective = "PERSP"
            active_r3d.view_rotation = VIEW_PERSP
            _, done_p2 = type(plan_proto)().execute(ctx_front)
            v_dir = _quat_rot(active_r3d.view_rotation, (0.0, 0.0, -1.0))
            v_up = _quat_rot(active_r3d.view_rotation, (0.0, 1.0, 0.0))
            neg_z = tuple(-c for c in front_plane.zaxis)
            check(
                done_p2
                and active_r3d.view_perspective == "ORTHO"
                and _vec_close(v_dir, neg_z, tol=1e-9)
                and _vec_close(v_up, front_plane.yaxis, tol=1e-9),
                f"Plan on Front-like CPlane aligns dir={v_dir} to -z={neg_z} and up={v_up} to y={front_plane.yaxis}",
            )

            # (c) CPlane origin (5, 5, 0) -> view target is (5, 5, 0)
            shifted_plane = cplane.CPlane((5.0, 5.0, 0.0), (1.0, 0.0, 0.0), (0.0, 1.0, 0.0))
            ctx_shift = _MockCtx(shifted_plane)
            _, done_p3 = type(plan_proto)().execute(ctx_shift)
            check(
                done_p3 and _vec_close(active_r3d.view_location, (5.0, 5.0, 0.0)),
                f"Plan moves view_location to CPlane origin (5,5,0) (got {active_r3d.view_location})",
            )

            # (d) No 3D viewport -> explicit refusal
            fake_ui.active_pane_area = lambda: None
            msg_none, done_none = type(plan_proto)().execute(ctx_plan)
            check(
                done_none and "No 3D viewport" in (msg_none or ""),
                f"Plan refuses cleanly when no active 3D viewport exists ({msg_none!r})",
            )
        finally:
            if saved_ui is None:
                sys.modules.pop("narwhal3d.ui", None)
            else:
                sys.modules["narwhal3d.ui"] = saved_ui
            if saved_pkg_ui is None:
                if hasattr(sys.modules["narwhal3d"], "ui"):
                    delattr(sys.modules["narwhal3d"], "ui")
            else:
                setattr(sys.modules["narwhal3d"], "ui", saved_pkg_ui)


def main():
    before_mods = set(sys.modules.keys())
    with _scoped_pure_core_env():
        _run_native_and_history_tests()
        _run_located_face_test()
        _run_command_tests()
    after_mods = set(sys.modules.keys())
    leaked = {
        k for k in (after_mods - before_mods)
        if not _is_real_native_ext(k, sys.modules.get(k))
    }
    removed = before_mods - after_mods
    check(
        not leaked and not removed,
        f"Isolated test helpers restore sys.modules cleanly on exit (leaked={sorted(leaked)}, removed={sorted(removed)})",
    )
    passed = sum(1 for ok, _ in checks if ok)
    failed = [lbl for ok, lbl in checks if not ok]
    print(f"Summary: {passed}/{len(checks)} passed")
    if failed:
        raise SystemExit(f"Failed checks: {failed}")


if __name__ == "__main__":
    main()
