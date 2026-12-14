"""Tests for Sphere, Cylinder, and Cone construction modes (#58).

Verifies:
1. `narwhal3d.native_primitive_modes` adapter contract (missing library refusal, zero Python
   fallback; pure solver unit tests live in `native/pure_core/src/primitive_modes.rs`).
2. Command-level workflows for `SphereCmd`, `CylinderCmd`, and `ConeCmd` in
   `narwhal3d.commands`:
   - Default `Center` + `Radius` (+ `Height`) behaviour preserved.
   - `2Point`, `3Point`, `Vertical` (unlocked and locked radius), `Orientation`,
     `AroundCurve`, `FitPoints` (preselected and prompted).
   - Exact analytic solid calls (`bridge.make_sphere`, `make_cylinder`, `make_cone`),
     durable recipes + OCCT face types/volumes when OCCT/rhino3dm are present.
   - Single Undo step per command execution.
   - Explicit named refusals for unbuilt options (`Tangent`, `ProjectOsnap`) and
     degenerate inputs with zero document mutation.
"""
from __future__ import annotations

import importlib.util
import math
import os
import sys
import types
import unittest

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
if ROOT not in sys.path:
    sys.path.insert(0, ROOT)


def _ensure_pure_core_env():
    if os.environ.get("NARWHAL_PURE_CORE"):
        return
    lib_name = (
        "narwhal_pure_core.dll"
        if sys.platform == "win32"
        else ("libnarwhal_pure_core.dylib" if sys.platform == "darwin" else "libnarwhal_pure_core.so")
    )
    candidate = os.path.join(ROOT, "native", "pure_core", "target", "release", lib_name)
    if os.path.isfile(candidate):
        os.environ["NARWHAL_PURE_CORE"] = candidate


_ensure_pure_core_env()


def _load_direct(mod_name: str, rel_path: str):
    spec = importlib.util.spec_from_file_location(mod_name, os.path.join(ROOT, rel_path))
    mod = importlib.util.module_from_spec(spec)
    sys.modules[mod_name] = mod
    spec.loader.exec_module(mod)
    return mod


def _has_real_rhino3dm() -> bool:
    try:
        import rhino3dm  # noqa: F401
        return True
    except ImportError:
        return False


class _IsolatedCommandsEnv:
    """Context manager that loads `narwhal3d.commands` with real `rhino3dm` if
    available, or with clean minimal stubs while restoring BOTH `sys.modules`
    and `narwhal3d` package attributes on exit.
    """

    def __enter__(self):
        self._saved_modules = dict(sys.modules)
        self._existing_pkg = sys.modules.get("narwhal3d")
        self._saved_pkg_attrs = (
            dict(self._existing_pkg.__dict__) if self._existing_pkg is not None else None
        )
        self.using_real_r3 = _has_real_rhino3dm()
        self.recorded_calls = []

        try:
            if self.using_real_r3:
                pkg = types.ModuleType("narwhal3d")
                pkg.__path__ = [os.path.join(ROOT, "narwhal3d")]
                sys.modules["narwhal3d"] = pkg
                self.cplane = _load_direct("narwhal3d.cplane", "narwhal3d/cplane.py")
                self.bridge = _load_direct("narwhal3d.bridge", "narwhal3d/bridge.py")
                self.model = _load_direct("narwhal3d.model", "narwhal3d/model.py")
                _load_direct("narwhal3d.options", "narwhal3d/options.py")
                self.commands = _load_direct("narwhal3d.commands", "narwhal3d/commands.py")
                from narwhal3d import kernel as _kernel
                from narwhal3d.kernel import occt_backend as _ob
                self.kernel = _kernel
                self.ob = _ob
                return self

            # Build isolated stub environment for hosts without rhino3dm/Blender.
            r3_stub = types.ModuleType("rhino3dm")

            class _Point3d:
                def __init__(self, x=0.0, y=0.0, z=0.0):
                    self.X, self.Y, self.Z = float(x), float(y), float(z)

            class _Point:
                def __init__(self, loc):
                    self.Location = loc

            class _PointCloud:
                def __init__(self, pts):
                    self._pts = [_Point3d(*p) for p in pts]

                def GetPoints(self):
                    return list(self._pts)

            class _Curve:
                pass

            class _PolylineCurve(_Curve):
                pass

            class _LineCurve(_Curve):
                pass

            class _ArcCurve(_Curve):
                pass

            class _PolyCurve(_Curve):
                pass

            class _NurbsCurve(_Curve):
                pass

            class _NurbsSurface:
                pass

            class _Brep:
                pass

            class _Mesh:
                pass

            r3_stub.Point3d = _Point3d
            r3_stub.Point = _Point
            r3_stub.PointCloud = _PointCloud
            r3_stub.Curve = _Curve
            r3_stub.LineCurve = _LineCurve
            r3_stub.ArcCurve = _ArcCurve
            r3_stub.PolylineCurve = _PolylineCurve
            r3_stub.PolyCurve = _PolyCurve
            r3_stub.NurbsCurve = _NurbsCurve
            r3_stub.NurbsSurface = _NurbsSurface
            r3_stub.Brep = _Brep
            r3_stub.Mesh = _Mesh
            r3_stub.ObjectMode = types.SimpleNamespace(Normal=0, Hidden=1, Locked=2)
            sys.modules["rhino3dm"] = r3_stub
            self.r3 = r3_stub

            class _MockCurve(_Curve):
                """Stand-in ``r3.Curve`` line for AroundCurve tests on the mock path."""

                def __init__(self, origin=(2.0, 0.0, 1.0), direction=(0.0, 1.0, 0.0)):
                    self.origin = origin
                    self.direction = direction
                    self.Domain = types.SimpleNamespace(T0=-100.0, T1=100.0)
                    self.SpanCount = 1
                    self.IsClosed = False
                    self.Knots = None

                def IsLinear(self):
                    return True

                def PointAt(self, t):
                    ox, oy, oz = self.origin
                    dx, dy, dz = self.direction
                    return _Point3d(ox + t * dx, oy + t * dy, oz + t * dz)

                def DerivativeAt(self, t, _order):
                    dx, dy, dz = self.direction
                    return [self.PointAt(t), _Point3d(dx, dy, dz), _Point3d(0.0, 0.0, 0.0)]

                def TangentAt(self, _t):
                    dx, dy, dz = self.direction
                    norm = math.sqrt(dx * dx + dy * dy + dz * dz)
                    return _Point3d(dx / norm, dy / norm, dz / norm)

            class _MockCircleCurve(_Curve):
                """Stand-in ``r3.Curve`` circle in XY plane with non-constant tangent."""

                def __init__(self, center=(0.0, 0.0, 0.0), radius=10.0):
                    self.center = center
                    self.radius = float(radius)
                    self.Domain = types.SimpleNamespace(T0=0.0, T1=math.tau)
                    self.SpanCount = 4
                    self.IsClosed = True
                    self.Knots = None

                def IsLinear(self):
                    return False

                def PointAt(self, t):
                    cx, cy, cz = self.center
                    return _Point3d(
                        cx + self.radius * math.cos(t),
                        cy + self.radius * math.sin(t),
                        cz,
                    )

                def DerivativeAt(self, t, _order):
                    r = self.radius
                    ca, sa = math.cos(t), math.sin(t)
                    return [
                        self.PointAt(t),
                        _Point3d(-r * sa, r * ca, 0.0),
                        _Point3d(-r * ca, -r * sa, 0.0),
                    ]

                def TangentAt(self, t):
                    return _Point3d(-math.sin(t), math.cos(t), 0.0)

            self.MockCurve = _MockCurve
            self.MockCircleCurve = _MockCircleCurve

            pkg = types.ModuleType("narwhal3d")
            pkg.__path__ = [os.path.join(ROOT, "narwhal3d")]
            sys.modules["narwhal3d"] = pkg

            for mod_name, rel in (
                ("narwhal3d.cplane", "narwhal3d/cplane.py"),
                ("narwhal3d.native_primitive_modes", "narwhal3d/native_primitive_modes.py"),
                ("narwhal3d.native_unit_table", "narwhal3d/native_unit_table.py"),
                ("narwhal3d.native_unit_ops", "narwhal3d/native_unit_ops.py"),
                ("narwhal3d.units", "narwhal3d/units.py"),
                ("narwhal3d.native_nearest", "narwhal3d/native_nearest.py"),
                ("narwhal3d.nearest", "narwhal3d/nearest.py"),
                ("narwhal3d.options", "narwhal3d/options.py"),
                ("narwhal3d.coords", "narwhal3d/coords.py"),
                ("narwhal3d.native_document_session", "narwhal3d/native_document_session.py"),
                ("narwhal3d.native_command", "narwhal3d/native_command.py"),
                ("narwhal3d.gumball", "narwhal3d/gumball.py"),
                ("narwhal3d.osnap", "narwhal3d/osnap.py"),
                ("narwhal3d.selection_state", "narwhal3d/selection_state.py"),
            ):
                loaded = _load_direct(mod_name, rel)
                setattr(pkg, mod_name.split(".")[-1], loaded)
            self.cplane = sys.modules["narwhal3d.cplane"]
            self.npm = sys.modules["narwhal3d.native_primitive_modes"]
            self.opts = sys.modules["narwhal3d.options"]
            self.coords = sys.modules["narwhal3d.coords"]

            class _BridgeStub(types.ModuleType):
                def __getattr__(self, item):
                    if item.isupper():
                        return ("Normal",)
                    raise AttributeError(item)

            bridge_stub = _BridgeStub("narwhal3d.bridge")

            def _make_sphere(center, radius, plane=None):
                rec = ("sphere", tuple(center), float(radius), plane)
                self.recorded_calls.append(rec)
                return rec

            def _make_cylinder(center, radius, height, plane=None):
                rec = ("cylinder", tuple(center), float(radius), float(height), plane)
                self.recorded_calls.append(rec)
                return rec

            def _make_cone(center, base_radius, height, plane=None, solid=True):
                rec = ("cone", tuple(center), float(base_radius), float(height), plane, bool(solid))
                self.recorded_calls.append(rec)
                return rec

            def _make_rectangle_edge_midpoint(midpoint, edge_end, side_point, plane=None):
                px = tuple(float(c) for c in plane.xaxis) if plane is not None else (1.0, 0.0, 0.0)
                py = tuple(float(c) for c in plane.yaxis) if plane is not None else (0.0, 1.0, 0.0)
                corners = self.npm.solve_rect_edge_midpoint(midpoint, edge_end, side_point, px, py)
                rec = ("rect_edge_midpoint", corners)
                self.recorded_calls.append(rec)
                return rec

            def _make_planar_srf(boundaries):
                rec = ("planar_srf", boundaries[0])
                self.recorded_calls.append(rec)
                return [rec]

            def _polyline_vertices(geom):
                if isinstance(geom, tuple) and geom[0] == "rect_edge_midpoint":
                    c = list(geom[1])
                    return c + [c[0]]
                return []

            def _make_rounded_rectangle(corners, radius):
                rec = ("rounded_rect", tuple(corners), float(radius))
                self.recorded_calls.append(rec)
                return rec

            bridge_stub.make_sphere = _make_sphere
            bridge_stub.make_cylinder = _make_cylinder
            bridge_stub.make_cone = _make_cone
            bridge_stub.make_rectangle_edge_midpoint = _make_rectangle_edge_midpoint
            bridge_stub.make_planar_srf = _make_planar_srf
            bridge_stub._polyline_vertices = _polyline_vertices
            bridge_stub.make_rounded_rectangle = _make_rounded_rectangle
            sys.modules["narwhal3d.bridge"] = bridge_stub
            setattr(pkg, "bridge", bridge_stub)
            self.bridge = bridge_stub

            analysis_stub = types.ModuleType("narwhal3d.analysis")

            def _surface_area(geom):
                if isinstance(geom, tuple) and geom[0] == "planar_srf":
                    c = geom[1][1]
                    w = math.dist(c[0], c[1])
                    h = math.dist(c[1], c[2])
                    return w * h
                return 0.0

            analysis_stub.surface_area = _surface_area
            sys.modules["narwhal3d.analysis"] = analysis_stub
            setattr(pkg, "analysis", analysis_stub)

            # Minimal stubs for unrelated sibling imports in commands.py.
            class _ConstStub(types.ModuleType):
                def __getattr__(self, item):
                    if item.isupper():
                        return ("Default",)
                    raise AttributeError(item)

            stub_names = (
                "curve_inputs", "coil", "conics", "catenary", "tween", "handlecurve",
                "nurbs_data", "native_document_adapter", "native_metadata", "model",
                "undo", "divide", "project", "extend", "named_cplanes",
                "user_text", "grid_settings",
                "layer_states", "alias_table", "document_clipboard",
            )
            for name in stub_names:
                fq = f"narwhal3d.{name}"
                m = _ConstStub(fq)
                sys.modules[fq] = m
                setattr(pkg, name, m)

            self.commands = _load_direct("narwhal3d.commands", "narwhal3d/commands.py")
            setattr(pkg, "commands", self.commands)
            return self
        except Exception:
            self.__exit__(*sys.exc_info())
            raise

    def __exit__(self, exc_type, exc, tb):
        # Restore sys.modules completely, except native extension packages (OCP,
        # real rhino3dm): a compiled module cannot be re-imported once dropped, so a
        # later lazy `from OCP.X import ...` would find a half-registered package.
        # On the mock path, `rhino3dm` is our pure-Python stub and must be removed.
        skip_prefixes = ("OCP", "rhino3dm") if self.using_real_r3 else ("OCP",)
        for key in list(sys.modules.keys()):
            if (key not in self._saved_modules
                    and key.split(".")[0] not in skip_prefixes):
                del sys.modules[key]
        for key, mod in self._saved_modules.items():
            sys.modules[key] = mod
        # Restore narwhal3d package attributes if it existed beforehand.
        if self._existing_pkg is not None and self._saved_pkg_attrs is not None:
            self._existing_pkg.__dict__.clear()
            self._existing_pkg.__dict__.update(self._saved_pkg_attrs)
        return False


class _FakeRegistry:
    """The object-registry surface native commands bind to: the revision advances once per
    added object, as the real registry does on an observed capture."""

    def __init__(self, ctx):
        self._ctx = ctx

    def snapshot(self):
        return None

    def object_registry_revision(self):
        return {"revision": len(self._ctx.added), "owner": 1}

    def rollback_scope(self):
        # Native Rectangle (#415) holds a rollback scope across its publication.
        return types.SimpleNamespace(release=lambda: None)


class _FakeCtx:
    """Minimal command context tracking added geometries and single-step Undo."""

    def __init__(self, plane=None, objects=None, selected=None):
        self.plane = plane
        self.objects = dict(objects or {})
        self._selected = list(selected or [])
        self.added = []
        self.undo_records = []
        self._undo_depth = 0

        class _Undo:
            def __init__(self, owner):
                self._owner = owner

            def abandon(self):
                self._owner._undo_depth = max(0, self._owner._undo_depth - 1)

            # The native Rectangle (#415) publication boundary reads the open record.
            _open = None
            captured = False

            @property
            def recording(self):
                return self._owner._undo_depth > 0

        self.undo = _Undo(self)
        self.counters = {}
        self.model = _FakeRegistry(self)

    def begin_undo(self, label):
        if self._undo_depth == 0:
            self._current_label = label
            self._start_added = len(self.added)
        self._undo_depth += 1

    def end_undo(self):
        self._undo_depth -= 1
        if self._undo_depth == 0 and len(self.added) > self._start_added:
            self.undo_records.append((self._current_label, len(self.added) - self._start_added))

    def add_geometry(self, geom, base_name, layer_index=None):
        nm = f"{base_name}{len(self.added) + 1}"
        self.added.append((nm, geom))
        self.objects[nm] = geom
        return nm, nm

    def geom_by_name(self, name):
        return self.objects.get(name)

    def object_by_name(self, name):
        if name in self.objects:
            return types.SimpleNamespace(name=name, geometry=self.objects[name])
        return None

    def selected_objects(self):
        return [
            types.SimpleNamespace(name=n, geometry=self.objects[n])
            for n in self._selected
            if n in self.objects
        ]

    def select_by_names(self, names):
        self._selected = list(names)

    def active_cplane(self):
        return self.plane

    def note_change(self, label=None):
        pass


class TestNativePrimitiveModesAdapter(unittest.TestCase):
    """Python ctypes adapter refusal contract (no Python fallback)."""

    @classmethod
    def setUpClass(cls):
        if "narwhal3d" not in sys.modules:
            pkg = types.ModuleType("narwhal3d")
            pkg.__path__ = [os.path.join(ROOT, "narwhal3d")]
            sys.modules["narwhal3d"] = pkg
        cls.cplane = _load_direct("narwhal3d.cplane", "narwhal3d/cplane.py")
        cls.npm = _load_direct(
            "narwhal3d.native_primitive_modes", "narwhal3d/native_primitive_modes.py"
        )

    def test_required_native_refuses_empty_env_without_fallback(self):
        prev = os.environ.get("NARWHAL_PURE_CORE")
        prev_cache = self.npm._cache
        try:
            os.environ["NARWHAL_PURE_CORE"] = ""
            self.npm._cache = None
            with self.assertRaises(self.npm.NativePrimitiveModesError):
                self.npm.solve_2point((0, 0, 0), (2, 0, 0), (1, 0, 0), (0, 1, 0))
            with self.assertRaises(self.npm.NativePrimitiveModesError):
                self.npm.solve_rect_edge_midpoint(
                    (0, 0, 0), (5, 0, 0), (2, 3, 0), (1, 0, 0), (0, 1, 0)
                )
        finally:
            if prev is None:
                os.environ.pop("NARWHAL_PURE_CORE", None)
            else:
                os.environ["NARWHAL_PURE_CORE"] = prev
            self.npm._cache = prev_cache


class TestPrimitiveModeCommands(unittest.TestCase):
    """End-to-end command tests for SphereCmd, CylinderCmd, and ConeCmd."""

    def _run(self, env, cmd_cls, inputs, ctx=None):
        ctx = ctx or _FakeCtx(plane=env.cplane.WORLD_TOP)
        cmd = cmd_cls()
        cmd.begin(ctx)
        msg, done = None, False
        for line in inputs:
            msg, done = cmd.feed(line, ctx)
            if done:
                break
        return cmd, ctx, msg, done

    def _assert_exact_solid(
        self, env, geom, expected_types, expected_volume, expected_bbox=None, tol=1e-9
    ):
        """Verify exact rhino3dm + OCCT solid, bbox, face types, volume, and recipe replay."""
        recipe = env.kernel.recipe_of(geom)
        self.assertTrue(recipe, "solid must carry a durable construction recipe")
        self.assertIsNone(env.kernel.honesty_problem(geom))
        self.assertEqual(env.kernel.representation_of(geom), env.kernel.ANALYTIC)
        self.assertTrue(getattr(geom, "IsSolid", False))
        if expected_bbox is not None:
            # rhino3dm.Brep.GetBoundingBox() returns the NURBS control-hull box,
            # which conservatively contains the tight surface box (especially for
            # rotated rational NURBS spheres). Exact tight bounds are checked
            # below via OCCT tight_bbox().
            bb = geom.GetBoundingBox()
            got_min = (bb.Min.X, bb.Min.Y, bb.Min.Z)
            got_max = (bb.Max.X, bb.Max.Y, bb.Max.Z)
            for got, exp in zip(got_min, expected_bbox[:3]):
                self.assertLessEqual(got, exp + 1e-5)
            for got, exp in zip(got_max, expected_bbox[3:]):
                self.assertGreaterEqual(got, exp - 1e-5)
        if env.ob.available():
            # Pure analytic primitives (sphere, cylinder, solid cone) record
            # recipes via _record() without registering an OCCT master; verify
            # master if present and always verify durable recipe replay.
            master = env.kernel.master_of(geom)
            if master is not None:
                self.assertTrue(env.ob.is_airtight(master))
                self.assertEqual(env.ob.face_types(master), expected_types)
                vol = env.ob.volume(master)
                self.assertLess(abs(vol - expected_volume) / expected_volume, tol)
            # Durable recipe replay (e.g. save/reload rehydration, including oriented spheres).
            rebuilt = env.ob.from_recipe(recipe)
            self.assertIsNotNone(rebuilt)
            self.assertTrue(env.ob.is_airtight(rebuilt))
            self.assertEqual(env.ob.face_types(rebuilt), expected_types)
            rebuilt_vol = env.ob.volume(rebuilt)
            self.assertLess(abs(rebuilt_vol - expected_volume) / expected_volume, tol)
            if expected_bbox is not None:
                lo, hi = env.ob.tight_bbox(rebuilt)
                for got, exp in zip(tuple(lo) + tuple(hi), expected_bbox):
                    self.assertAlmostEqual(got, exp, places=5)

    def test_default_modes_unchanged(self):
        with _IsolatedCommandsEnv() as env:
            _, ctx, msg, done = self._run(env, env.commands.SphereCmd, ["1,2,3", "4"])
            self.assertTrue(done)
            self.assertIn("Created Sphere", msg)
            self.assertEqual(len(ctx.undo_records), 1)
            if not env.using_real_r3:
                self.assertEqual(env.recorded_calls[-1], ("sphere", (1.0, 2.0, 3.0), 4.0, None))
            else:
                self._assert_exact_solid(
                    env,
                    ctx.added[-1][1],
                    {"SPHERE": 1},
                    4.0 / 3.0 * math.pi * 4.0 ** 3,
                    expected_bbox=(-3.0, -2.0, -1.0, 5.0, 6.0, 7.0),
                )

            _, ctx, msg, done = self._run(env, env.commands.CylinderCmd, ["0,0,0", "2", "5"])
            self.assertTrue(done)
            self.assertIn("Created Cylinder", msg)
            self.assertEqual(len(ctx.undo_records), 1)
            if env.using_real_r3:
                self._assert_exact_solid(
                    env,
                    ctx.added[-1][1],
                    {"CYLINDER": 1, "PLANE": 2},
                    math.pi * 2.0 ** 2 * 5.0,
                    expected_bbox=(-2.0, -2.0, 0.0, 2.0, 2.0, 5.0),
                )

            _, ctx, msg, done = self._run(env, env.commands.ConeCmd, ["0,0,0", "3", "6"])
            self.assertTrue(done)
            self.assertIn("Created Cone", msg)
            self.assertEqual(len(ctx.undo_records), 1)
            if env.using_real_r3:
                self._assert_exact_solid(
                    env,
                    ctx.added[-1][1],
                    {"CONE": 1, "PLANE": 1},
                    math.pi * 3.0 ** 2 * 6.0 / 3.0,
                    expected_bbox=(-3.0, -3.0, 0.0, 3.0, 3.0, 6.0),
                )

    def test_cylinder_native_policy_diameter_sticky_and_refusals(self):
        """#488: default CylinderCmd delegates base/radius/Diameter/end/sticky policy to command_core."""
        with _IsolatedCommandsEnv() as env:
            # Radius 5, height 10 -> volume 250*pi.
            _, ctx_r, msg_r, done_r = self._run(env, env.commands.CylinderCmd, ["0,0,0", "5", "10"])
            self.assertTrue(done_r)
            self.assertIn("Created Cylinder", msg_r)
            self.assertEqual(len(ctx_r.undo_records), 1)
            if not env.using_real_r3:
                kind, ctr, r, h, _pl = env.recorded_calls[-1]
                self.assertEqual((kind, ctr), ("cylinder", (0.0, 0.0, 0.0)))
                self.assertAlmostEqual(r, 5.0, places=12)
                self.assertAlmostEqual(h, 10.0, places=12)
            else:
                self._assert_exact_solid(
                    env,
                    ctx_r.added[-1][1],
                    {"CYLINDER": 1, "PLANE": 2},
                    250.0 * math.pi,
                    expected_bbox=(-5.0, -5.0, 0.0, 5.0, 5.0, 10.0),
                )

            # Diameter 10, height 10 -> identical r=5, h=10 (volume 250*pi, never 1000*pi).
            _, ctx_d, msg_d, done_d = self._run(
                env, env.commands.CylinderCmd, ["0,0,0", "Diameter", "10", "10"]
            )
            self.assertTrue(done_d)
            self.assertIn("Created Cylinder", msg_d)
            self.assertEqual(len(ctx_d.undo_records), 1)
            if not env.using_real_r3:
                kind, ctr, r, h, _pl = env.recorded_calls[-1]
                self.assertEqual((kind, ctr), ("cylinder", (0.0, 0.0, 0.0)))
                self.assertAlmostEqual(r, 5.0, places=12)
                self.assertAlmostEqual(h, 10.0, places=12)
            else:
                self._assert_exact_solid(
                    env,
                    ctx_d.added[-1][1],
                    {"CYLINDER": 1, "PLANE": 2},
                    250.0 * math.pi,
                    expected_bbox=(-5.0, -5.0, 0.0, 5.0, 5.0, 10.0),
                )

            # Enter at Radius and End reuses sticky (5.0, 10.0) from the previous run.
            _, ctx_s, msg_s, done_s = self._run(env, env.commands.CylinderCmd, ["0,0,0", "", ""])
            self.assertTrue(done_s)
            self.assertIn("Created Cylinder", msg_s)
            if not env.using_real_r3:
                _, _, r, h, _ = env.recorded_calls[-1]
                self.assertAlmostEqual(r, 5.0, places=12)
                self.assertAlmostEqual(h, 10.0, places=12)
            else:
                self._assert_exact_solid(
                    env,
                    ctx_s.added[-1][1],
                    {"CYLINDER": 1, "PLANE": 2},
                    250.0 * math.pi,
                )

            # Zero radius or height refused with no document change.
            for bad in (["0,0,0", "0", "10"], ["0,0,0", "5", "0"]):
                _, ctx_b, msg_b, done_b = self._run(env, env.commands.CylinderCmd, bad)
                self.assertTrue(done_b)
                self.assertIn("positive", msg_b)
                self.assertEqual(ctx_b.added, [])

            # Direct execute() without compatibility mode is refused (default policy lives in Rust).
            cmd_direct = env.commands.CylinderCmd()
            with self.assertRaises(env.commands.native_command.CommandError):
                cmd_direct.execute(_FakeCtx(plane=env.cplane.WORLD_TOP))

            # Sticky sync: native run (r=5, h=10) synced _sticky_store(), so a subsequent
            # compat-mode hand-off (Circumference) reuses sticky height 10.0 on Enter.
            self.assertAlmostEqual(env.commands.CylinderCmd()._sticky_store()[1], 5.0, places=12)
            self.assertAlmostEqual(env.commands.CylinderCmd()._sticky_store()[2], 10.0, places=12)
            _, ctx_c, msg_c, done_c = self._run(
                env,
                env.commands.CylinderCmd,
                ["Circumference", "0,0,0", repr(2.0 * math.pi * 3.0), ""],
            )
            self.assertTrue(done_c)
            self.assertIn("Created Cylinder", msg_c)
            if not env.using_real_r3:
                _, _, r, h, _ = env.recorded_calls[-1]
                self.assertAlmostEqual(r, 3.0, places=12)
                self.assertAlmostEqual(h, 10.0, places=12)

            # Axis constraint: None at Base and Radius, (base, plane.zaxis) at End of cylinder.
            plane = env.cplane.WORLD_FRONT
            ctx_ax = _FakeCtx(plane=plane)
            cmd_ax = env.commands.CylinderCmd()
            cmd_ax.begin(ctx_ax)
            self.assertIsNone(cmd_ax.axis_constraint(plane))
            cmd_ax.feed("1,2,0", ctx_ax)
            self.assertIsNone(cmd_ax.axis_constraint(plane))
            cmd_ax.feed("4", ctx_ax)
            expected_base = plane.to_world(1.0, 2.0, 0.0)
            self.assertEqual(
                cmd_ax.axis_constraint(plane),
                (expected_base, tuple(float(c) for c in plane.zaxis)),
            )
            # on_cancel() closes and clears the native session handle.
            cmd_ax.on_cancel()
            self.assertIsNone(cmd_ax._native)
            self.assertIsNone(cmd_ax.axis_constraint(plane))

            # Effect-execution exception still closes the native session handle.
            class _FailingCtx(_FakeCtx):
                def add_geometry(self, geom, base_name, layer_index=None):
                    raise RuntimeError("injected add_geometry failure")

            ctx_fail = _FailingCtx(plane=env.cplane.WORLD_TOP)
            cmd_fail = env.commands.CylinderCmd()
            cmd_fail.begin(ctx_fail)
            cmd_fail.feed("0,0,0", ctx_fail)
            cmd_fail.feed("2", ctx_fail)
            with self.assertRaises(RuntimeError):
                cmd_fail.feed("5", ctx_fail)
            self.assertIsNone(cmd_fail._native)

    def test_cylinder_native_session_feeds_the_live_preview(self):
        """Review r9 finding 2: the native Cylinder session's accepted base and radius reach
        the real preview consumer (`preview.preview_cylinder`), radius and diameter alike."""
        with _IsolatedCommandsEnv() as env:
            preview = _load_direct("narwhal3d.preview", "narwhal3d/preview.py")
            plane = env.cplane.WORLD_TOP
            for size_lines, radius in ((["3"], 3.0), (["Diameter", "8"], 4.0)):
                ctx = _FakeCtx(plane=plane)
                cmd = env.commands.CylinderCmd()
                cmd.begin(ctx)
                cmd.feed("1,2,0", ctx)
                self.assertEqual(cmd.args, [(1.0, 2.0, 0.0)])
                base_only = preview.preview_cylinder(cmd.args, (4.0, 2.0, 0.0), plane)
                self.assertEqual(len(base_only), 2, "base circle and radius line")
                for line in size_lines:
                    cmd.feed(line, ctx)
                self.assertTrue(cmd.prompt.startswith("End of cylinder"), cmd.prompt)
                self.assertEqual(len(cmd.args), 2)
                self.assertAlmostEqual(cmd.args[1], radius, places=12)
                wire = preview.preview_cylinder(cmd.args, (1.0, 2.0, 5.0), plane)
                self.assertGreater(len(wire), 2, "base, top and edges once the radius is set")
                rim = max(math.dist(p, (1.0, 2.0, 0.0)) for p in wire[0])
                self.assertAlmostEqual(rim, radius, places=9)
                cmd.on_cancel()

    def test_cylinder_sticky_single_source_of_truth_native_compat_native(self):
        """#488 review: native -> compat (Circumference) -> native Enter must share ONE sticky store."""
        with _IsolatedCommandsEnv() as env:
            # 1. Native run: r=4, h=6.
            _, _ctx1, msg1, done1 = self._run(
                env, env.commands.CylinderCmd, ["0,0,0", "4", "6"]
            )
            self.assertTrue(done1)
            self.assertIn("Created Cylinder", msg1)

            # 2. Compat run: Circumference 18.85 (r = 18.85 / (2*pi) ~= 3.000), h=7.
            expected_r = 18.85 / (2.0 * math.pi)
            expected_h = 7.0
            _, _ctx2, msg2, done2 = self._run(
                env, env.commands.CylinderCmd, ["0,0,0", "Circumference", "18.85", "7"]
            )
            self.assertTrue(done2)
            self.assertIn("Created Cylinder", msg2)
            store = env.commands.CylinderCmd()._sticky_store()
            self.assertAlmostEqual(store[1], expected_r, places=9)
            self.assertAlmostEqual(store[2], expected_h, places=9)

            # 3. Native run with Enter defaults: must show <3.000> and <7.000> and build r~=3, h=7.
            ctx3 = _FakeCtx(plane=env.cplane.WORLD_TOP)
            cmd3 = env.commands.CylinderCmd()
            cmd3.begin(ctx3)
            _, done3 = cmd3.feed("0,0,0", ctx3)
            self.assertFalse(done3)
            self.assertIn(f"<{expected_r:.3f}>", cmd3.prompt)
            _, done3 = cmd3.feed("", ctx3)
            self.assertFalse(done3)
            self.assertIn(f"<{expected_h:.3f}>", cmd3.prompt)
            msg3, done3 = cmd3.feed("", ctx3)
            self.assertTrue(done3)
            self.assertIn("Created Cylinder", msg3)
            if not env.using_real_r3:
                kind, ctr, r, h, _pl = env.recorded_calls[-1]
                self.assertEqual((kind, ctr), ("cylinder", (0.0, 0.0, 0.0)))
                self.assertAlmostEqual(r, expected_r, places=9)
                self.assertAlmostEqual(h, expected_h, places=9)
            else:
                self._assert_exact_solid(
                    env,
                    ctx3.added[-1][1],
                    {"CYLINDER": 1, "PLANE": 2},
                    math.pi * expected_r ** 2 * expected_h,
                    expected_bbox=(-expected_r, -expected_r, 0.0, expected_r, expected_r, expected_h),
                )

    def test_2point_and_3point_all_three_primitives(self):
        with _IsolatedCommandsEnv() as env:
            # Sphere 2Point
            _, ctx, msg, done = self._run(
                env, env.commands.SphereCmd, ["2Point", "0,0,0", "6,0,0"]
            )
            self.assertTrue(done)
            self.assertIn("Created Sphere", msg)
            self.assertEqual(len(ctx.undo_records), 1)
            if not env.using_real_r3:
                kind, center, radius, _ = env.recorded_calls[-1]
                self.assertEqual(kind, "sphere")
                self.assertEqual(center, (3.0, 0.0, 0.0))
                self.assertAlmostEqual(radius, 3.0, places=12)
            else:
                self._assert_exact_solid(
                    env,
                    ctx.added[-1][1],
                    {"SPHERE": 1},
                    4.0 / 3.0 * math.pi * 3.0 ** 3,
                    expected_bbox=(0.0, -3.0, -3.0, 6.0, 3.0, 3.0),
                )

            # Sphere 3Point
            _, ctx, msg, done = self._run(
                env, env.commands.SphereCmd, ["3Point", "5,0,0", "0,5,0", "-5,0,0"]
            )
            self.assertTrue(done)
            self.assertIn("Created Sphere", msg)
            self.assertEqual(len(ctx.undo_records), 1)
            if not env.using_real_r3:
                _, center, radius, _ = env.recorded_calls[-1]
                for g, e in zip(center, (0.0, 0.0, 0.0)):
                    self.assertAlmostEqual(g, e, places=12)
                self.assertAlmostEqual(radius, 5.0, places=12)
            else:
                self._assert_exact_solid(
                    env,
                    ctx.added[-1][1],
                    {"SPHERE": 1},
                    4.0 / 3.0 * math.pi * 5.0 ** 3,
                    expected_bbox=(-5.0, -5.0, -5.0, 5.0, 5.0, 5.0),
                )

            # Cylinder 2Point in Front CPlane
            front_ctx = _FakeCtx(plane=env.cplane.WORLD_FRONT)
            _, ctx, msg, done = self._run(
                env,
                env.commands.CylinderCmd,
                ["2Point", "w0,0,0", "w4,0,0", "10"],
                ctx=front_ctx,
            )
            self.assertTrue(done)
            self.assertIn("Created Cylinder", msg)
            self.assertEqual(len(ctx.undo_records), 1)
            if not env.using_real_r3:
                kind, center, radius, height, pl = env.recorded_calls[-1]
                self.assertEqual(kind, "cylinder")
                self.assertEqual(center, (2.0, 0.0, 0.0))
                self.assertAlmostEqual(radius, 2.0, places=12)
                self.assertAlmostEqual(height, 10.0, places=12)
                self.assertAlmostEqual(pl.zaxis[1], -1.0, places=12)
            else:
                self._assert_exact_solid(
                    env,
                    ctx.added[-1][1],
                    {"CYLINDER": 1, "PLANE": 2},
                    math.pi * 2.0 ** 2 * 10.0,
                    expected_bbox=(0.0, -10.0, -2.0, 4.0, 0.0, 2.0),
                )

            # Cone 3Point
            _, ctx, msg, done = self._run(
                env,
                env.commands.ConeCmd,
                ["3Point", "w3,0,0", "w0,3,0", "w-3,0,0", "9"],
            )
            self.assertTrue(done)
            self.assertIn("Created Cone", msg)
            self.assertEqual(len(ctx.undo_records), 1)
            if not env.using_real_r3:
                kind, center, radius, height, _pl, solid = env.recorded_calls[-1]
                self.assertEqual(kind, "cone")
                self.assertAlmostEqual(radius, 3.0, places=12)
                self.assertAlmostEqual(height, 9.0, places=12)
                self.assertTrue(solid)
            else:
                self._assert_exact_solid(
                    env,
                    ctx.added[-1][1],
                    {"CONE": 1, "PLANE": 1},
                    math.pi * 3.0 ** 2 * 9.0 / 3.0,
                    expected_bbox=(-3.0, -3.0, 0.0, 3.0, 3.0, 9.0),
                )

    def test_vertical_cylinder_and_cone(self):
        with _IsolatedCommandsEnv() as env:
            # Unlocked radius via pick point
            _, ctx, msg, done = self._run(
                env, env.commands.CylinderCmd, ["Vertical", "0,0,0", "3,0,0", "8"]
            )
            self.assertTrue(done)
            self.assertIn("Created Cylinder", msg)
            self.assertEqual(len(ctx.undo_records), 1)
            if not env.using_real_r3:
                _, center, radius, height, pl = env.recorded_calls[-1]
                self.assertEqual(center, (0.0, 0.0, 0.0))
                self.assertAlmostEqual(radius, 3.0, places=12)
                self.assertAlmostEqual(height, 8.0, places=12)
                # Base circle stands vertically (yaxis == world +Z, zaxis horizontal).
                self.assertAlmostEqual(pl.yaxis[2], 1.0, places=12)
                self.assertAlmostEqual(pl.zaxis[2], 0.0, places=12)
            else:
                self._assert_exact_solid(
                    env,
                    ctx.added[-1][1],
                    {"CYLINDER": 1, "PLANE": 2},
                    math.pi * 3.0 ** 2 * 8.0,
                    expected_bbox=(-3.0, -8.0, -3.0, 3.0, 0.0, 3.0),
                )

            # Locked radius typed before direction pick on Cone
            _, ctx, msg, done = self._run(
                env, env.commands.ConeCmd, ["Vertical", "0,0,0", "4.5", "1,0,0", "7"]
            )
            self.assertTrue(done)
            self.assertIn("Created Cone", msg)
            if not env.using_real_r3:
                _, _center, radius, height, _pl, _solid = env.recorded_calls[-1]
                self.assertAlmostEqual(radius, 4.5, places=12)
                self.assertAlmostEqual(height, 7.0, places=12)
            else:
                self._assert_exact_solid(
                    env,
                    ctx.added[-1][1],
                    {"CONE": 1, "PLANE": 1},
                    math.pi * 4.5 ** 2 * 7.0 / 3.0,
                    expected_bbox=(-4.5, -7.0, -4.5, 4.5, 0.0, 4.5),
                )

    def test_orientation_sphere(self):
        with _IsolatedCommandsEnv() as env:
            _, ctx, msg, done = self._run(
                env,
                env.commands.SphereCmd,
                ["Orientation", "1,2,3", "1,5,7", "Diameter", "6"],
            )
            self.assertTrue(done)
            self.assertIn("Created Sphere", msg)
            self.assertEqual(len(ctx.undo_records), 1)
            if not env.using_real_r3:
                _, center, radius, pl = env.recorded_calls[-1]
                self.assertEqual(center, (1.0, 2.0, 3.0))
                self.assertAlmostEqual(radius, 3.0, places=12)
                self.assertIsNotNone(pl)
                self.assertAlmostEqual(pl.zaxis[1], 0.6, places=12)
                self.assertAlmostEqual(pl.zaxis[2], 0.8, places=12)
            else:
                self._assert_exact_solid(
                    env,
                    ctx.added[-1][1],
                    {"SPHERE": 1},
                    4.0 / 3.0 * math.pi * 3.0 ** 3,
                    expected_bbox=(-2.0, -1.0, 0.0, 4.0, 5.0, 6.0),
                )

    def test_around_curve_all_three(self):
        with _IsolatedCommandsEnv() as env:
            if env.using_real_r3:
                import rhino3dm as r3
                crv = r3.LineCurve(r3.Point3d(2.0, -5.0, 1.0), r3.Point3d(2.0, 15.0, 1.0))
            else:
                crv = env.MockCurve((2.0, 0.0, 1.0), (0.0, 1.0, 0.0))

            ctx = _FakeCtx(plane=env.cplane.WORLD_TOP, objects={"Crv1": crv})
            _, ctx, msg, done = self._run(
                env,
                env.commands.CylinderCmd,
                ["AroundCurve", "Crv1", "w2,4,1", "2.5", "6"],
                ctx=ctx,
            )
            self.assertTrue(done)
            self.assertIn("Created Cylinder", msg)
            self.assertEqual(len(ctx.undo_records), 1)
            if not env.using_real_r3:
                _, center, radius, height, pl = env.recorded_calls[-1]
                for g, e in zip(center, (2.0, 4.0, 1.0)):
                    self.assertAlmostEqual(g, e, places=12)
                self.assertAlmostEqual(radius, 2.5, places=12)
                self.assertAlmostEqual(height, 6.0, places=12)
                self.assertAlmostEqual(pl.zaxis[1], 1.0, places=12)
            else:
                self._assert_exact_solid(
                    env,
                    ctx.added[-1][1],
                    {"CYLINDER": 1, "PLANE": 2},
                    math.pi * 2.5 ** 2 * 6.0,
                    expected_bbox=(-0.5, 4.0, -1.5, 4.5, 10.0, 3.5),
                )

            ctx_s = _FakeCtx(plane=env.cplane.WORLD_TOP, objects={"Crv1": crv}, selected=["Crv1"])
            _, ctx_s, msg, done = self._run(
                env, env.commands.SphereCmd, ["AroundCurve", "w2,3,1", "1.5"], ctx=ctx_s
            )
            self.assertTrue(done)
            self.assertIn("Created Sphere", msg)
            if env.using_real_r3:
                self._assert_exact_solid(
                    env,
                    ctx_s.added[-1][1],
                    {"SPHERE": 1},
                    4.0 / 3.0 * math.pi * 1.5 ** 3,
                    expected_bbox=(0.5, 1.5, -0.5, 3.5, 4.5, 2.5),
                )

            ctx_c = _FakeCtx(plane=env.cplane.WORLD_TOP, objects={"Crv1": crv}, selected=["Crv1"])
            _, ctx_c, msg, done = self._run(
                env, env.commands.ConeCmd, ["AroundCurve", "w2,3,1", "2.0", "5.0"], ctx=ctx_c
            )
            self.assertTrue(done)
            self.assertIn("Created Cone", msg)
            if env.using_real_r3:
                self._assert_exact_solid(
                    env,
                    ctx_c.added[-1][1],
                    {"CONE": 1, "PLANE": 1},
                    math.pi * 2.0 ** 2 * 5.0 / 3.0,
                    expected_bbox=(0.0, 3.0, -1.0, 4.0, 8.0, 3.0),
                )

    def test_fit_points_sphere_cylinder_cone(self):
        with _IsolatedCommandsEnv() as env:
            if env.using_real_r3:
                import rhino3dm as r3
                mk_pt = lambda p: r3.Point(r3.Point3d(*p))
            else:
                mk_pt = lambda p: types.SimpleNamespace(fit_points=[p])

            sphere_objs = {
                "P1": mk_pt((3.0, 0.0, 0.0)),
                "P2": mk_pt((-3.0, 0.0, 0.0)),
                "P3": mk_pt((0.0, 3.0, 0.0)),
                "P4": mk_pt((0.0, 0.0, 3.0)),
            }
            ctx_s = _FakeCtx(
                plane=env.cplane.WORLD_TOP,
                objects=sphere_objs,
                selected=list(sphere_objs.keys()),
            )
            _, ctx_s, msg, done = self._run(env, env.commands.SphereCmd, ["FitPoints"], ctx=ctx_s)
            self.assertTrue(done)
            self.assertIn("Created Sphere", msg)
            self.assertEqual(len(ctx_s.undo_records), 1)
            if not env.using_real_r3:
                _, center, radius, _ = env.recorded_calls[-1]
                for g, e in zip(center, (0.0, 0.0, 0.0)):
                    self.assertAlmostEqual(g, e, places=11)
                self.assertAlmostEqual(radius, 3.0, places=11)
            else:
                self._assert_exact_solid(
                    env,
                    ctx_s.added[-1][1],
                    {"SPHERE": 1},
                    4.0 / 3.0 * math.pi * 3.0 ** 3,
                    expected_bbox=(-3.0, -3.0, -3.0, 3.0, 3.0, 3.0),
                )

            circle_objs = {
                "C1": mk_pt((4.0, 0.0, 0.0)),
                "C2": mk_pt((0.0, 4.0, 0.0)),
                "C3": mk_pt((-4.0, 0.0, 0.0)),
                "C4": mk_pt((0.0, -4.0, 0.0)),
            }
            ctx_cyl = _FakeCtx(
                plane=env.cplane.WORLD_TOP,
                objects=circle_objs,
                selected=list(circle_objs.keys()),
            )
            _, ctx_cyl, msg, done = self._run(
                env, env.commands.CylinderCmd, ["FitPoints", "7"], ctx=ctx_cyl
            )
            self.assertTrue(done)
            self.assertIn("Created Cylinder", msg)
            self.assertEqual(len(ctx_cyl.undo_records), 1)
            if not env.using_real_r3:
                _, center, radius, height, _pl = env.recorded_calls[-1]
                for g, e in zip(center, (0.0, 0.0, 0.0)):
                    self.assertAlmostEqual(g, e, places=11)
                self.assertAlmostEqual(radius, 4.0, places=11)
                self.assertAlmostEqual(height, 7.0, places=12)
            else:
                self._assert_exact_solid(
                    env,
                    ctx_cyl.added[-1][1],
                    {"CYLINDER": 1, "PLANE": 2},
                    math.pi * 4.0 ** 2 * 7.0,
                    expected_bbox=(-4.0, -4.0, 0.0, 4.0, 4.0, 7.0),
                )

            ctx_cone = _FakeCtx(
                plane=env.cplane.WORLD_TOP,
                objects=circle_objs,
                selected=list(circle_objs.keys()),
            )
            _, ctx_cone, msg, done = self._run(
                env, env.commands.ConeCmd, ["FitPoints", "9"], ctx=ctx_cone
            )
            self.assertTrue(done)
            self.assertIn("Created Cone", msg)
            if env.using_real_r3:
                self._assert_exact_solid(
                    env,
                    ctx_cone.added[-1][1],
                    {"CONE": 1, "PLANE": 1},
                    math.pi * 4.0 ** 2 * 9.0 / 3.0,
                    expected_bbox=(-4.0, -4.0, 0.0, 4.0, 4.0, 9.0),
                )

    def test_fit_points_prompted_selection(self):
        """Prompted (non-preselected) FitPoints by typing object names + Enter."""
        with _IsolatedCommandsEnv() as env:
            if env.using_real_r3:
                import rhino3dm as r3
                mk_pt = lambda p: r3.Point(r3.Point3d(*p))
            else:
                mk_pt = lambda p: types.SimpleNamespace(fit_points=[p])

            sphere_objs = {
                "P1": mk_pt((2.0, 0.0, 0.0)),
                "P2": mk_pt((-2.0, 0.0, 0.0)),
                "P3": mk_pt((0.0, 2.0, 0.0)),
                "P4": mk_pt((0.0, 0.0, 2.0)),
            }
            ctx_s = _FakeCtx(plane=env.cplane.WORLD_TOP, objects=sphere_objs)
            _, ctx_s, msg, done = self._run(
                env,
                env.commands.SphereCmd,
                ["FitPoints", "P1", "P2", "P3", "P4", ""],
                ctx=ctx_s,
            )
            self.assertTrue(done)
            self.assertIn("Created Sphere", msg)
            self.assertEqual(len(ctx_s.undo_records), 1)
            if not env.using_real_r3:
                _, center, radius, _ = env.recorded_calls[-1]
                for g, e in zip(center, (0.0, 0.0, 0.0)):
                    self.assertAlmostEqual(g, e, places=11)
                self.assertAlmostEqual(radius, 2.0, places=11)
            else:
                self._assert_exact_solid(
                    env,
                    ctx_s.added[-1][1],
                    {"SPHERE": 1},
                    4.0 / 3.0 * math.pi * 2.0 ** 3,
                    expected_bbox=(-2.0, -2.0, -2.0, 2.0, 2.0, 2.0),
                )

            circle_objs = {
                "C1": mk_pt((3.0, 0.0, 0.0)),
                "C2": mk_pt((0.0, 3.0, 0.0)),
                "C3": mk_pt((-3.0, 0.0, 0.0)),
            }
            ctx_c = _FakeCtx(plane=env.cplane.WORLD_TOP, objects=circle_objs)
            _, ctx_c, msg, done = self._run(
                env,
                env.commands.CylinderCmd,
                ["FitPoints", "C1", "C2", "C3", "", "w0,0,4"],
                ctx=ctx_c,
            )
            self.assertTrue(done)
            self.assertIn("Created Cylinder", msg)
            if not env.using_real_r3:
                _, _center, radius, height, _pl = env.recorded_calls[-1]
                self.assertAlmostEqual(radius, 3.0, places=11)
                self.assertAlmostEqual(height, 4.0, places=12)
            else:
                self._assert_exact_solid(
                    env,
                    ctx_c.added[-1][1],
                    {"CYLINDER": 1, "PLANE": 2},
                    math.pi * 3.0 ** 2 * 4.0,
                    expected_bbox=(-3.0, -3.0, 0.0, 3.0, 3.0, 4.0),
                )

    def test_unbuilt_modes_and_degenerate_inputs_refuse_cleanly(self):
        with _IsolatedCommandsEnv() as env:
            for cmd_cls in (env.commands.SphereCmd, env.commands.CylinderCmd, env.commands.ConeCmd):
                for unbuilt in ("Tangent", "ProjectOsnap"):
                    ctx = _FakeCtx(plane=env.cplane.WORLD_TOP)
                    _, ctx, msg, done = self._run(env, cmd_cls, [unbuilt], ctx=ctx)
                    self.assertFalse(done)
                    self.assertIn("not implemented yet", msg)
                    self.assertIn(unbuilt, msg)
                    self.assertEqual(ctx.added, [])

            # Degenerate collinear 3Point refuses with zero document change.
            _, ctx, msg, done = self._run(
                env, env.commands.SphereCmd, ["3Point", "0,0,0", "1,1,1", "2,2,2"]
            )
            self.assertTrue(done)
            self.assertIn("in a line", msg)
            self.assertEqual(ctx.added, [])

            # Degenerate coplanar FitPoints on Sphere refuses with zero document change.
            mk_pt = (
                (lambda p: __import__("rhino3dm").Point(__import__("rhino3dm").Point3d(*p)))
                if env.using_real_r3
                else (lambda p: types.SimpleNamespace(fit_points=[p]))
            )
            coplanar = {
                f"Q{i}": mk_pt(p)
                for i, p in enumerate(((1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0)))
            }
            ctx_bad = _FakeCtx(
                plane=env.cplane.WORLD_TOP, objects=coplanar, selected=list(coplanar.keys())
            )
            _, ctx_bad, msg, done = self._run(
                env, env.commands.SphereCmd, ["FitPoints"], ctx=ctx_bad
            )
            self.assertTrue(done)
            self.assertIn("4 non-coplanar", msg)
            self.assertEqual(ctx_bad.added, [])

    def test_vertical_numeric_lock_negative_radius_and_diameter_after_commit(self):
        with _IsolatedCommandsEnv() as env:
            ctx = _FakeCtx(plane=env.cplane.WORLD_TOP)
            cmd = env.commands.CylinderCmd()
            cmd.begin(ctx)
            cmd.feed("Vertical", ctx)
            cmd.feed("0,0,0", ctx)
            msg_neg, done_neg = cmd.feed("-1", ctx)
            self.assertFalse(done_neg)
            self.assertIn("positive", msg_neg)
            self.assertIsNone(cmd._locked_radius)
            msg_num, done_num = cmd.feed("2", ctx)
            self.assertFalse(done_num)
            self.assertIsNone(msg_num)
            self.assertAlmostEqual(cmd._locked_radius, 2.0, places=12)
            cmd.feed("5,0,0", ctx)
            msg_late, done_late = cmd.feed("Diameter", ctx)
            self.assertFalse(done_late)
            self.assertIn("committed", msg_late)
            self.assertEqual(cmd.size_mode, "radius")
            msg_ok, done_ok = cmd.feed("6", ctx)
            self.assertTrue(done_ok)
            self.assertIn("Created Cylinder", msg_ok)
            if not env.using_real_r3:
                _, _c, r, h, _pl = env.recorded_calls[-1]
                self.assertAlmostEqual(r, 2.0, places=12)
                self.assertAlmostEqual(h, 6.0, places=12)
            else:
                self._assert_exact_solid(
                    env,
                    ctx.added[-1][1],
                    {"CYLINDER": 1, "PLANE": 2},
                    math.pi * 2.0 ** 2 * 6.0,
                )

    def test_refused_mode_switch_preserves_active_mode(self):
        with _IsolatedCommandsEnv() as env:
            ctx2 = _FakeCtx(plane=env.cplane.WORLD_TOP)
            cmd2 = env.commands.SphereCmd()
            cmd2.begin(ctx2)
            cmd2.feed("2Point", ctx2)
            msg_ref, done_ref = cmd2.feed("3Point", ctx2)
            self.assertFalse(done_ref)
            self.assertIn("before the first point", msg_ref)
            self.assertEqual(cmd2.mode, "2Point")
            self.assertNotIn("3Point", cmd2.active_modes())

    def test_3point_height_location_measures_from_circumcenter(self):
        with _IsolatedCommandsEnv() as env:
            ctx3 = _FakeCtx(plane=env.cplane.WORLD_TOP)
            cmd3 = env.commands.CylinderCmd()
            cmd3.begin(ctx3)
            for line in ("3Point", "w1,0,0", "w0,1,0", "w-1,0,0"):
                cmd3.feed(line, ctx3)
            ac = cmd3.axis_constraint(env.cplane.WORLD_TOP)
            self.assertIsNotNone(ac)
            for g, e in zip(ac[0], (0.0, 0.0, 0.0)):
                self.assertAlmostEqual(g, e, places=12)
            msg3, done3 = cmd3.feed("w0,0,5", ctx3)
            self.assertTrue(done3)
            self.assertIn("Created Cylinder", msg3)
            if not env.using_real_r3:
                _, _c, r, h, _pl = env.recorded_calls[-1]
                self.assertAlmostEqual(r, 1.0, places=12)
                self.assertAlmostEqual(h, 5.0, places=12)
            else:
                self._assert_exact_solid(
                    env,
                    ctx3.added[-1][1],
                    {"CYLINDER": 1, "PLANE": 2},
                    math.pi * 1.0 ** 2 * 5.0,
                    expected_bbox=(-1.0, -1.0, 0.0, 1.0, 1.0, 5.0),
                )

    def test_fit_points_cylinder_height_location_and_sticky_isolation(self):
        with _IsolatedCommandsEnv() as env:
            default_r_before = env.commands.CylinderCmd()._sticky_store()[1]
            mk_pt = (
                (lambda p: __import__("rhino3dm").Point(__import__("rhino3dm").Point3d(*p)))
                if env.using_real_r3
                else (lambda p: types.SimpleNamespace(fit_points=[p]))
            )
            c_objs = {
                "F1": mk_pt((2.0, 0.0, 0.0)),
                "F2": mk_pt((0.0, 2.0, 0.0)),
                "F3": mk_pt((-2.0, 0.0, 0.0)),
            }
            ctx4 = _FakeCtx(plane=env.cplane.WORLD_TOP, objects=c_objs, selected=list(c_objs))
            _, ctx4, msg4, done4 = self._run(
                env, env.commands.CylinderCmd, ["FitPoints", "w0,0,5"], ctx=ctx4
            )
            self.assertTrue(done4)
            self.assertIn("Created Cylinder", msg4)
            self.assertEqual(env.commands.CylinderCmd()._sticky_store()[1], default_r_before)
            if not env.using_real_r3:
                _, _c, r, h, _pl = env.recorded_calls[-1]
                self.assertAlmostEqual(r, 2.0, places=12)
                self.assertAlmostEqual(h, 5.0, places=12)
            else:
                self._assert_exact_solid(
                    env,
                    ctx4.added[-1][1],
                    {"CYLINDER": 1, "PLANE": 2},
                    math.pi * 2.0 ** 2 * 5.0,
                    expected_bbox=(-2.0, -2.0, 0.0, 2.0, 2.0, 5.0),
                )

    def test_around_curve_axis_constraint_and_cached_frame(self):
        with _IsolatedCommandsEnv() as env:
            if not env.using_real_r3:
                crv = env.MockCurve((0.0, 0.0, 0.0), (1.0, 0.0, 0.0))
                ctx5 = _FakeCtx(plane=env.cplane.WORLD_TOP, objects={"Rail": crv}, selected=["Rail"])
                cmd5 = env.commands.CylinderCmd()
                cmd5.begin(ctx5)
                cmd5.feed("AroundCurve", ctx5)
                cmd5.feed("w0,0,0", ctx5)
                # Mutate rail origin mid-command; cached frame must stay consistent.
                crv.origin = (0.0, 10.0, 0.0)
                cmd5.feed("w0,2,0", ctx5)
                ac5 = cmd5.axis_constraint(env.cplane.WORLD_TOP)
                self.assertIsNotNone(ac5)
                self.assertAlmostEqual(ac5[1][0], 1.0, places=12)
                msg5, done5 = cmd5.feed("4", ctx5)
                self.assertTrue(done5)
                self.assertIn("Created Cylinder", msg5)
                _, center5, r5, h5, _pl5 = env.recorded_calls[-1]
                self.assertEqual(center5, (0.0, 0.0, 0.0))
                self.assertAlmostEqual(r5, 2.0, places=12)
                self.assertAlmostEqual(h5, 4.0, places=12)

    def test_extract_fit_points_point4d_and_nurbs_surface_grid(self):
        with _IsolatedCommandsEnv() as env:
            if not env.using_real_r3:
                class _Pt4:
                    def __init__(self, x, y, z, w):
                        self.X, self.Y, self.Z, self.W = x, y, z, w

                class _Grid:
                    CountU = 2
                    CountV = 2

                    def GetPoint(self, u, v):
                        return _Pt4(float(u) * 2.0, float(v) * 2.0, 0.0, 2.0)

                ns = env.commands.r3.NurbsSurface()
                ns.Points = _Grid()
                ctx6 = _FakeCtx(plane=env.cplane.WORLD_TOP, objects={"Srf": ns})
                extracted = env.commands._extract_fit_points(["Srf"], ctx6)
                self.assertEqual(
                    extracted,
                    [(0.0, 0.0, 0.0), (0.0, 1.0, 0.0), (1.0, 0.0, 0.0), (1.0, 1.0, 0.0)],
                )

    def test_around_curve_curved_arc_non_constant_tangent(self):
        """AroundCurve on a curved circle must evaluate tangent at the picked parameter,
        not a constant or endpoint tangent."""
        with _IsolatedCommandsEnv() as env:
            if env.using_real_r3:
                import rhino3dm as r3
                crv = r3.Circle(r3.Point3d(0.0, 0.0, 0.0), 10.0).ToNurbsCurve()
            else:
                crv = env.MockCircleCurve(center=(0.0, 0.0, 0.0), radius=10.0)

            # Pick off-curve along theta = 60 deg (radius 12 -> projects to radius 10).
            pick_x = 6.0
            pick_y = 6.0 * math.sqrt(3.0)
            exp_pt = (5.0, 5.0 * math.sqrt(3.0), 0.0)
            exp_tan = (-math.sqrt(3.0) / 2.0, 0.5, 0.0)
            pick_str = f"w{pick_x:.12f},{pick_y:.12f},0"

            for cmd_cls, args, exp_types, exp_vol in (
                (
                    env.commands.CylinderCmd,
                    ["AroundCurve", pick_str, "2.0", "6.0"],
                    {"CYLINDER": 1, "PLANE": 2},
                    math.pi * 2.0 ** 2 * 6.0,
                ),
                (
                    env.commands.ConeCmd,
                    ["AroundCurve", pick_str, "2.5", "5.0"],
                    {"CONE": 1, "PLANE": 1},
                    math.pi * 2.5 ** 2 * 5.0 / 3.0,
                ),
                (
                    env.commands.SphereCmd,
                    ["AroundCurve", pick_str, "1.5"],
                    {"SPHERE": 1},
                    4.0 / 3.0 * math.pi * 1.5 ** 3,
                ),
            ):
                ctx = _FakeCtx(plane=env.cplane.WORLD_TOP, objects={"Arc": crv}, selected=["Arc"])
                _, ctx, msg, done = self._run(env, cmd_cls, args, ctx=ctx)
                self.assertTrue(done)
                self.assertIn(f"Created {cmd_cls.name}", msg)
                self.assertEqual(len(ctx.undo_records), 1)
                if not env.using_real_r3:
                    call = env.recorded_calls[-1]
                    center = call[1]
                    pl = call[3] if cmd_cls is env.commands.SphereCmd else call[4]
                    for g, e in zip(center, exp_pt):
                        self.assertAlmostEqual(g, e, places=10)
                    dot = sum(a * b for a, b in zip(pl.zaxis, exp_tan))
                    self.assertAlmostEqual(abs(dot), 1.0, places=10)
                else:
                    geom = ctx.added[-1][1]
                    self._assert_exact_solid(env, geom, exp_types, exp_vol)
                    xf = env.kernel.recipe_of(geom)["xform"]
                    origin = (xf[3], xf[7], xf[11])
                    zaxis = (xf[2], xf[6], xf[10])
                    for g, e in zip(origin, exp_pt):
                        self.assertAlmostEqual(g, e, places=6)
                    dot = sum(a * b for a, b in zip(zaxis, exp_tan))
                    self.assertAlmostEqual(abs(dot), 1.0, places=6)

    def test_asymmetric_off_origin_3point_and_fit_points(self):
        """Non-symmetric, off-origin, tilted-plane inputs for 3Point and FitPoints."""
        with _IsolatedCommandsEnv() as env:
            # 1. Asymmetric tilted 3Point: circle centered at (1, 2, 3), r = 5,
            #    in plane u=(1,0,0), v=(0,0.8,-0.6), normal=(0,0.6,0.8).
            #    p1 = c + 5u = (6, 2, 3)
            #    p2 = c + 5v = (1, 6, 0)
            #    p3 = c + 5(-0.6u - 0.8v) = (-2, -1.2, 5.4)
            exp_c = (1.0, 2.0, 3.0)
            exp_n = (0.0, 0.6, 0.8)
            _, ctx_3s, msg, done = self._run(
                env,
                env.commands.SphereCmd,
                ["3Point", "w6,2,3", "w1,6,0", "w-2,-1.2,5.4"],
            )
            self.assertTrue(done)
            self.assertIn("Created Sphere", msg)
            if not env.using_real_r3:
                _, c, r, pl = env.recorded_calls[-1]
                for g, e in zip(c, exp_c):
                    self.assertAlmostEqual(g, e, places=10)
                self.assertAlmostEqual(r, 5.0, places=10)
                dot = sum(a * b for a, b in zip(pl.zaxis, exp_n))
                self.assertAlmostEqual(abs(dot), 1.0, places=10)
            else:
                geom = ctx_3s.added[-1][1]
                self._assert_exact_solid(
                    env,
                    geom,
                    {"SPHERE": 1},
                    4.0 / 3.0 * math.pi * 5.0 ** 3,
                    expected_bbox=(-4.0, -3.0, -2.0, 6.0, 7.0, 8.0),
                )
                xf = env.kernel.recipe_of(geom)["xform"]
                zaxis = (xf[2], xf[6], xf[10])
                self.assertAlmostEqual(abs(sum(a * b for a, b in zip(zaxis, exp_n))), 1.0, places=6)

            _, ctx_3c, msg, done = self._run(
                env,
                env.commands.CylinderCmd,
                ["3Point", "w6,2,3", "w1,6,0", "w-2,-1.2,5.4", "7"],
            )
            self.assertTrue(done)
            self.assertIn("Created Cylinder", msg)
            if not env.using_real_r3:
                _, c, r, h, pl = env.recorded_calls[-1]
                for g, e in zip(c, exp_c):
                    self.assertAlmostEqual(g, e, places=10)
                self.assertAlmostEqual(r, 5.0, places=10)
                self.assertAlmostEqual(h, 7.0, places=10)
                dot = sum(a * b for a, b in zip(pl.zaxis, exp_n))
                self.assertAlmostEqual(abs(dot), 1.0, places=10)
            else:
                geom = ctx_3c.added[-1][1]
                self._assert_exact_solid(
                    env, geom, {"CYLINDER": 1, "PLANE": 2}, math.pi * 5.0 ** 2 * 7.0
                )
                xf = env.kernel.recipe_of(geom)["xform"]
                for g, e in zip((xf[3], xf[7], xf[11]), exp_c):
                    self.assertAlmostEqual(g, e, places=6)
                zaxis = (xf[2], xf[6], xf[10])
                self.assertAlmostEqual(abs(sum(a * b for a, b in zip(zaxis, exp_n))), 1.0, places=6)

            # 2. Asymmetric off-origin FitPoints Sphere: center (2.5, -1.5, 4.0), r = 5.0.
            mk_pt = (
                (lambda p: __import__("rhino3dm").Point(__import__("rhino3dm").Point3d(*p)))
                if env.using_real_r3
                else (lambda p: types.SimpleNamespace(fit_points=[p]))
            )
            sphere_pts = {
                "S1": mk_pt((7.5, -1.5, 4.0)),
                "S2": mk_pt((-0.5, 2.5, 4.0)),
                "S3": mk_pt((2.5, -4.5, 8.0)),
                "S4": mk_pt((5.5, -1.5, 0.0)),
                "S5": mk_pt((-1.5, -1.5, 7.0)),
            }
            ctx_fs = _FakeCtx(
                plane=env.cplane.WORLD_TOP,
                objects=sphere_pts,
                selected=list(sphere_pts.keys()),
            )
            _, ctx_fs, msg, done = self._run(env, env.commands.SphereCmd, ["FitPoints"], ctx=ctx_fs)
            self.assertTrue(done)
            self.assertIn("Created Sphere", msg)
            if not env.using_real_r3:
                _, c, r, _ = env.recorded_calls[-1]
                for g, e in zip(c, (2.5, -1.5, 4.0)):
                    self.assertAlmostEqual(g, e, places=10)
                self.assertAlmostEqual(r, 5.0, places=10)
            else:
                self._assert_exact_solid(
                    env,
                    ctx_fs.added[-1][1],
                    {"SPHERE": 1},
                    4.0 / 3.0 * math.pi * 5.0 ** 3,
                    expected_bbox=(-2.5, -6.5, -1.0, 7.5, 3.5, 9.0),
                )

            # 3. Asymmetric tilted off-origin FitPoints Cylinder:
            #    circle centered at (1, 2, 3), r = 5, normal (0, 0.6, 0.8), height = 7.
            u = (1.0, 0.0, 0.0)
            v = (0.0, 0.8, -0.6)
            circle_pts = {}
            for idx, ang in enumerate((0.1, 1.3, 2.7, 4.2, 5.5)):
                ca, sa = math.cos(ang), math.sin(ang)
                pt = tuple(exp_c[k] + 5.0 * (ca * u[k] + sa * v[k]) for k in range(3))
                circle_pts[f"T{idx}"] = mk_pt(pt)
            ctx_fc = _FakeCtx(
                plane=env.cplane.WORLD_TOP,
                objects=circle_pts,
                selected=list(circle_pts.keys()),
            )
            _, ctx_fc, msg, done = self._run(
                env, env.commands.CylinderCmd, ["FitPoints", "7"], ctx=ctx_fc
            )
            self.assertTrue(done)
            self.assertIn("Created Cylinder", msg)
            if not env.using_real_r3:
                _, c, r, h, pl = env.recorded_calls[-1]
                for g, e in zip(c, exp_c):
                    self.assertAlmostEqual(g, e, places=10)
                self.assertAlmostEqual(r, 5.0, places=10)
                self.assertAlmostEqual(h, 7.0, places=10)
                self.assertAlmostEqual(abs(sum(a * b for a, b in zip(pl.zaxis, exp_n))), 1.0, places=10)
            else:
                geom = ctx_fc.added[-1][1]
                self._assert_exact_solid(
                    env, geom, {"CYLINDER": 1, "PLANE": 2}, math.pi * 5.0 ** 2 * 7.0
                )
                xf = env.kernel.recipe_of(geom)["xform"]
                for g, e in zip((xf[3], xf[7], xf[11]), exp_c):
                    self.assertAlmostEqual(g, e, places=6)
                zaxis = (xf[2], xf[6], xf[10])
                self.assertAlmostEqual(abs(sum(a * b for a, b in zip(zaxis, exp_n))), 1.0, places=6)


class TestRectPlaneEdgeMidpoint(unittest.TestCase):
    """End-to-end Rust DLL and command tests for Rectangle & Plane EdgeMidpoint (#450)."""

    def _run(self, env, cmd_cls, feeds, plane=None):
        ctx = _FakeCtx(plane=plane or env.cplane.WORLD_TOP)
        cmd = cmd_cls()
        msg, done = cmd.begin(ctx)
        for text in feeds:
            if done:
                break
            msg, done = cmd.feed(text, ctx)
        return cmd, ctx, msg, done

    def _corners_of(self, env, geom):
        if env.using_real_r3:
            if hasattr(geom, "Edges"):
                # Planar surface Brep: inspect boundary vertices
                pts = []
                for i in range(len(geom.Vertices)):
                    v = geom.Vertices[i].Location
                    pts.append((v.X, v.Y, v.Z))
                return pts
            return list(env.bridge._polyline_vertices(geom)[:4])
        if geom[0] == "planar_srf":
            return list(geom[1][1])
        return list(geom[1])

    def test_rect_and_plane_edge_midpoint_world_top_and_negative_side(self):
        with _IsolatedCommandsEnv() as env:
            # 1. Positive side on World Top: M=(0,0,0), E=(5,0,0), S=(2,3,0)
            exp_pos = [
                (-5.0, 0.0, 0.0),
                (5.0, 0.0, 0.0),
                (5.0, 3.0, 0.0),
                (-5.0, 3.0, 0.0),
            ]
            _, ctx_r, msg_r, done_r = self._run(
                env, env.commands.RectangleCmd, ["EdgeMidpoint", "0,0,0", "5,0,0", "2,3,0"]
            )
            self.assertTrue(done_r)
            self.assertIn("Created Rectangle", msg_r)
            self.assertEqual(len(ctx_r.added), 1)
            got_r = self._corners_of(env, ctx_r.added[0][1])
            self.assertEqual(len(got_r), 4)
            for g, e in zip(got_r, exp_pos):
                self.assertLessEqual(math.dist(g, e), 1e-12)

            # 2. Negative side: S=(2,-3,0)
            exp_neg = [
                (-5.0, 0.0, 0.0),
                (5.0, 0.0, 0.0),
                (5.0, -3.0, 0.0),
                (-5.0, -3.0, 0.0),
            ]
            _, ctx_n, msg_n, done_n = self._run(
                env, env.commands.RectangleCmd, ["EdgeMidpoint", "0,0,0", "5,0,0", "2,-3,0"]
            )
            self.assertTrue(done_n)
            self.assertIn("Created Rectangle", msg_n)
            got_n = self._corners_of(env, ctx_n.added[0][1])
            for g, e in zip(got_n, exp_neg):
                self.assertLessEqual(math.dist(g, e), 1e-12)

            # 3. Plane EdgeMidpoint -> planar surface with exact same corners & area 30
            _, ctx_p, msg_p, done_p = self._run(
                env, env.commands.PlaneCmd, ["EdgeMidpoint", "0,0,0", "5,0,0", "2,3,0"]
            )
            self.assertTrue(done_p)
            self.assertIn("Created Plane", msg_p)
            self.assertIn("area 30", msg_p)
            self.assertEqual(len(ctx_p.added), 1)
            got_p = self._corners_of(env, ctx_p.added[0][1])
            self.assertEqual(len(got_p), 4)
            for e in exp_pos:
                self.assertTrue(any(math.dist(g, e) <= 1e-12 for g in got_p))

    def test_rect_and_plane_edge_midpoint_rotated_cplane_30_deg(self):
        with _IsolatedCommandsEnv() as env:
            ang = math.radians(30.0)
            rot = env.cplane.CPlane(
                (0.0, 0.0, 0.0),
                (math.cos(ang), math.sin(ang), 0.0),
                (-math.sin(ang), math.cos(ang), 0.0),
            )
            exp = [
                rot.to_world(-5.0, 0.0, 0.0),
                rot.to_world(5.0, 0.0, 0.0),
                rot.to_world(5.0, 3.0, 0.0),
                rot.to_world(-5.0, 3.0, 0.0),
            ]
            for cmd_cls in (env.commands.RectangleCmd, env.commands.PlaneCmd):
                _, ctx, msg, done = self._run(
                    env, cmd_cls, ["EdgeMidpoint", "0,0,0", "5,0,0", "2,3,0"], plane=rot
                )
                self.assertTrue(done, msg)
                self.assertEqual(len(ctx.added), 1)
                got = self._corners_of(env, ctx.added[0][1])
                for e in exp:
                    self.assertTrue(any(math.dist(g, e) <= 1e-12 for g in got))

    def test_rect_and_plane_edge_midpoint_refusals_and_around_curve(self):
        with _IsolatedCommandsEnv() as env:
            for cmd_cls, label in (
                (env.commands.RectangleCmd, "Rectangle"),
                (env.commands.PlaneCmd, "Plane"),
            ):
                # Zero-length edge
                _, ctx_z, msg_z, done_z = self._run(
                    env, cmd_cls, ["EdgeMidpoint", "1,2,0", "1,2,0", "1,5,0"]
                )
                self.assertTrue(done_z)
                self.assertIn("EdgeMidpoint", msg_z)
                self.assertEqual(len(ctx_z.added), 0)

                # Side point on edge line
                _, ctx_c, msg_c, done_c = self._run(
                    env, cmd_cls, ["EdgeMidpoint", "0,0,0", "5,0,0", "8,0,0"]
                )
                self.assertTrue(done_c)
                self.assertIn("EdgeMidpoint", msg_c)
                self.assertEqual(len(ctx_c.added), 0)

                # AroundCurve (oldgeo #564) is its own implemented mode, not a refusal.
                _, ctx_ac, msg_ac, _ = self._run(env, cmd_cls, ["AroundCurve"])
                self.assertNotIn("not implemented", msg_ac or "")
                self.assertIn(label, msg_ac)
                self.assertEqual(len(ctx_ac.added), 0)

    def test_rect_and_plane_edge_midpoint_preview(self):
        with _IsolatedCommandsEnv() as env:
            preview = _load_direct("narwhal3d.preview", "narwhal3d/preview.py")
            ang = math.radians(30.0)
            rot = env.cplane.CPlane(
                (0.0, 0.0, 0.0),
                (math.cos(ang), math.sin(ang), 0.0),
                (-math.sin(ang), math.cos(ang), 0.0),
            )
            for key, cmd_cls in (
                ("rectangle", env.commands.RectangleCmd),
                ("plane", env.commands.PlaneCmd),
            ):
                cmd = cmd_cls()
                cmd.begin(_FakeCtx(plane=rot))
                cmd.feed("EdgeMidpoint", _FakeCtx(plane=rot))

                m = rot.to_world(0.0, 0.0, 0.0)
                e = rot.to_world(5.0, 0.0, 0.0)
                s = rot.to_world(2.0, 3.0, 0.0)
                col = rot.to_world(8.0, 0.0, 0.0)

                # Step 2 (1 pick): first-edge guide symmetric about M
                guide = preview.segments(key, [m], e, rot, cmd=cmd)
                self.assertEqual(len(guide), 1)
                self.assertEqual(len(guide[0]), 2)
                self.assertLessEqual(math.dist(guide[0][0], rot.to_world(-5.0, 0.0, 0.0)), 1e-12)
                self.assertLessEqual(math.dist(guide[0][1], rot.to_world(5.0, 0.0, 0.0)), 1e-12)

                # Step 3 (2 picks): closed 4-corner preview matching committed corners
                segs = preview.segments(key, [m, e], s, rot, cmd=cmd)
                self.assertEqual(len(segs), 1)
                self.assertEqual(len(segs[0]), 5)
                self.assertLessEqual(math.dist(segs[0][0], segs[0][4]), 1e-12)
                _, ctx_c, _, done_c = self._run(
                    env, cmd_cls, ["EdgeMidpoint", "0,0,0", "5,0,0", "2,3,0"], plane=rot
                )
                self.assertTrue(done_c)
                committed = self._corners_of(env, ctx_c.added[0][1])
                for c in committed:
                    self.assertTrue(any(math.dist(p, c) <= 1e-12 for p in segs[0][:4]))

                # Collinear cursor falls back to first-edge guide
                fb = preview.segments(key, [m, e], col, rot, cmd=cmd)
                self.assertEqual(len(fb), 1)
                self.assertEqual(len(fb[0]), 2)
                self.assertLessEqual(math.dist(fb[0][0], rot.to_world(-5.0, 0.0, 0.0)), 1e-12)
                self.assertLessEqual(math.dist(fb[0][1], rot.to_world(5.0, 0.0, 0.0)), 1e-12)

    def test_rect_and_plane_vertical_to_edge_midpoint_switch(self):
        with _IsolatedCommandsEnv() as env:
            exp = [
                (-5.0, 0.0, 0.0),
                (5.0, 0.0, 0.0),
                (5.0, 3.0, 0.0),
                (-5.0, 3.0, 0.0),
            ]
            for cmd_cls in (env.commands.RectangleCmd, env.commands.PlaneCmd):
                cmd, ctx, msg, done = self._run(
                    env, cmd_cls, ["Vertical", "EdgeMidpoint", "0,0,0", "5,0,0", "2,3,0"]
                )
                self.assertTrue(done, msg)
                self.assertFalse(getattr(cmd, "_vertical_rect", False))
                self.assertEqual(len(ctx.added), 1)
                got = self._corners_of(env, ctx.added[0][1])
                for e in exp:
                    self.assertTrue(any(math.dist(g, e) <= 1e-12 for g in got))

    def test_rect_edge_midpoint_rounded_and_refused_after_first_point(self):
        with _IsolatedCommandsEnv() as env:
            # Rectangle EdgeMidpoint + Rounded
            _, ctx_rnd, msg_rnd, done_rnd = self._run(
                env,
                env.commands.RectangleCmd,
                ["EdgeMidpoint", "Rounded", "0,0,0", "5,0,0", "2,3,0", "0.5"],
            )
            self.assertTrue(done_rnd, msg_rnd)
            self.assertIn("Created Rectangle", msg_rnd)
            self.assertIn("R0.5", msg_rnd)
            self.assertEqual(len(ctx_rnd.added), 1)

            # EdgeMidpoint refused after first point (mode preserved, nothing added)
            for cmd_cls in (env.commands.RectangleCmd, env.commands.PlaneCmd):
                cmd, ctx_after, msg_after, done_after = self._run(
                    env, cmd_cls, ["0,0,0", "EdgeMidpoint"]
                )
                self.assertFalse(done_after)
                self.assertIn("before the first point", msg_after)
                self.assertNotEqual(getattr(cmd, "mode", None), "EdgeMidpoint")
                self.assertFalse(getattr(cmd, "_edge_midpoint", False))
                self.assertEqual(len(ctx_after.added), 0)


if __name__ == "__main__":
    unittest.main(verbosity=2)
