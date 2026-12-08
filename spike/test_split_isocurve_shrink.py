#!/usr/bin/env python3
"""Tests for Split Isocurve and Shrink (Issue #46).

Runs deterministic pure-core Rust DLL parity, refusal, and mocked SplitCmd
state-machine checks everywhere (including Windows hosts via ``--native-only``),
and runs full NarwhalModel / OCCT exact surface-split, Shrink=Yes domain-trimming,
recipe rebuild, and single-Undo-step tests when rhino3dm + OCP are available.

Missing rhino3dm/OCP in default mode fails loudly rather than silently skipping
full surface-split verification.
"""
from __future__ import annotations

import argparse
import importlib.util
import math
import os
from pathlib import Path
import sys
import types
import unittest

ROOT = Path(__file__).resolve().parents[1]


def _setup_package():
    pkg = sys.modules.get("narwhal3d")
    if pkg is None:
        pkg = types.ModuleType("narwhal3d")
        pkg.__path__ = [str(ROOT / "narwhal3d")]
        pkg.__package__ = "narwhal3d"
        sys.modules["narwhal3d"] = pkg
    return pkg


def _load(name: str, rel: str):
    if name in sys.modules:
        return sys.modules[name]
    spec = importlib.util.spec_from_file_location(name, str(ROOT / rel))
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


def _ensure_native_library():
    if os.environ.get("NARWHAL_PURE_CORE"):
        return
    suffix = (
        "narwhal_pure_core.dll"
        if sys.platform == "win32"
        else "libnarwhal_pure_core.dylib"
        if sys.platform == "darwin"
        else "libnarwhal_pure_core.so"
    )
    candidates = [
        ROOT / "narwhal3d" / "native" / suffix,
        ROOT / "native" / "pure_core" / "target" / "release" / suffix,
        ROOT / "native" / "pure_core" / "target" / "debug" / suffix,
        ROOT / "native" / "pure_core" / "target" / "x86_64-unknown-linux-gnu" / "release" / suffix,
    ]
    for candidate in candidates:
        if candidate.is_file():
            os.environ["NARWHAL_PURE_CORE"] = str(candidate)
            return
    raise SystemExit(
        "NARWHAL_PURE_CORE is required and no built pure_core library was found; "
        "native split_isocurve tests may not silently skip"
    )


_setup_package()
_ensure_native_library()
native_split = _load("narwhal3d.native_split_isocurve", "narwhal3d/native_split_isocurve.py")


def _reference_plan(u_domain, v_domain, direction, uv_points, *, u_period=0.0, v_period=0.0,
                    param_tol=0.0):
    """Independent Python oracle for parity comparison against Rust pure_core."""
    d_norm = direction.strip().lower()
    if d_norm not in ("u", "v", "both"):
        raise ValueError("direction")
    u0, u1 = u_domain
    v0, v1 = v_domain
    if not (math.isfinite(u0) and math.isfinite(u1) and u1 > u0):
        raise ValueError("domain")
    if not (math.isfinite(v0) and math.isfinite(v1) and v1 > v0):
        raise ValueError("domain")
    if not uv_points:
        raise ValueError("empty")
    u_eps = param_tol if param_tol > 0 else max((u1 - u0) * 1e-9, 1e-12)
    v_eps = param_tol if param_tol > 0 else max((v1 - v0) * 1e-9, 1e-12)

    def wrap(val, lo, hi, period, eps):
        if period <= 0 or (lo - eps <= val <= hi + eps):
            return val
        w = val - math.floor((val - lo) / period) * period
        if w < lo - eps:
            w += period
        elif w > hi + eps and (w - period) >= lo - eps:
            w -= period
        return w

    us, vs = [], []
    # Reference CAD convention (`Surface.IsoCurve`):
    # Direction=U -> U isocurve (u varies, v is constant -> v_params).
    # Direction=V -> V isocurve (v varies, u is constant -> u_params).
    need_const_v = d_norm in ("u", "both")
    need_const_u = d_norm in ("v", "both")
    for raw_u, raw_v in uv_points:
        if not (math.isfinite(raw_u) and math.isfinite(raw_v)):
            raise ValueError("non-finite")
        u = wrap(raw_u, u0, u1, u_period, u_eps)
        v = wrap(raw_v, v0, v1, v_period, v_eps)
        if not (u0 - u_eps <= u <= u1 + u_eps and v0 - v_eps <= v <= v1 + v_eps):
            raise ValueError("out-of-domain")
        if need_const_u and not (u0 + u_eps < u < u1 - u_eps):
            raise ValueError("boundary")
        if need_const_v and not (v0 + v_eps < v < v1 - v_eps):
            raise ValueError("boundary")
        if need_const_u:
            us.append(u)
        if need_const_v:
            vs.append(v)

    def dedup(vals, eps):
        out = []
        for x in sorted(vals):
            if not out or abs(x - out[-1]) > eps:
                out.append(x)
        return tuple(out)

    canon = {"u": "U", "v": "V", "both": "Both"}[d_norm]
    return native_split.IsocurveSplitPlan(
        direction=canon,
        u_params=dedup(us, u_eps),
        v_params=dedup(vs, v_eps),
    )


class NativeIsocurvePlanTests(unittest.TestCase):
    """Deterministic Rust DLL parity & refusal tests runnable without rhino3dm."""

    def test_missing_or_empty_library_is_refused(self):
        prev = os.environ.get("NARWHAL_PURE_CORE")
        try:
            os.environ["NARWHAL_PURE_CORE"] = ""
            native_split._reset_for_tests()
            with self.assertRaises(native_split.NativeSplitIsocurveError):
                native_split.plan_isocurve_split((0.0, 10.0), (0.0, 10.0), "U", [(5.0, 5.0)])
            os.environ["NARWHAL_PURE_CORE"] = str(ROOT / "missing_pure_core_lib.dll")
            native_split._reset_for_tests()
            with self.assertRaises(native_split.NativeSplitIsocurveError):
                native_split.plan_isocurve_split((0.0, 10.0), (0.0, 10.0), "U", [(5.0, 5.0)])
        finally:
            if prev is not None:
                os.environ["NARWHAL_PURE_CORE"] = prev
            else:
                os.environ.pop("NARWHAL_PURE_CORE", None)
            native_split._reset_for_tests()

    def test_rust_matches_independent_reference_for_u_v_both_and_periodic(self):
        cases = [
            # Direction=U (constant v): u=0 on U-boundary is allowed; v must be strictly interior
            ((0.0, 10.0), (0.0, 10.0), "U", [(0.0, 7.0), (10.0, 3.0), (8.0, 3.0 + 5e-10)], 0.0, 0.0, 1e-9),
            # Direction=V (constant u): v=0 on V-boundary is allowed; u must be strictly interior
            ((0.0, 10.0), (-4.0, 6.0), "v", [(3.0, -4.0), (7.5, 6.0), (3.0, 1.0)], 0.0, 0.0, 1e-9),
            ((-2.0, 8.0), (1.0, 5.0), "Both", [(3.0, 2.5), (0.5, 4.0), (3.0, 2.5)], 0.0, 0.0, 0.0),
            # Periodic U domain with Direction=V wraps u into (0, 2*pi)
            ((0.0, 2.0 * math.pi), (0.0, 12.0), "V", [(-0.75, 6.0), (2.0 * math.pi + 1.25, 4.0)], 2.0 * math.pi, 0.0, 0.0),
        ]
        for u_dom, v_dom, direction, pts, up, vp, tol in cases:
            got = native_split.plan_isocurve_split(
                u_dom, v_dom, direction, pts, u_period=up, v_period=vp, param_tol=tol
            )
            want = _reference_plan(
                u_dom, v_dom, direction, pts, u_period=up, v_period=vp, param_tol=tol
            )
            self.assertEqual(got, want)

    def test_u_isocurve_is_constant_v_and_v_isocurve_is_constant_u(self):
        # Asymmetric pick (u=3, v=1) on [0, 10] x [0, 6]:
        # Direction=U -> U isocurve (u varies, v=1 constant) -> v_params=(1.0,), u_params=()
        # Direction=V -> V isocurve (v varies, u=3 constant) -> u_params=(3.0,), v_params=()
        plan_u = native_split.plan_isocurve_split((0.0, 10.0), (0.0, 6.0), "U", [(3.0, 1.0)])
        self.assertEqual(plan_u.u_params, ())
        self.assertEqual(plan_u.v_params, (1.0,))

        plan_v = native_split.plan_isocurve_split((0.0, 10.0), (0.0, 6.0), "V", [(3.0, 1.0)])
        self.assertEqual(plan_v.u_params, (3.0,))
        self.assertEqual(plan_v.v_params, ())

    def test_refuses_invalid_direction_domain_boundary_and_out_of_domain(self):
        with self.assertRaises(ValueError):
            native_split.plan_isocurve_split((0.0, 10.0), (0.0, 10.0), "Diag", [(5.0, 5.0)])
        with self.assertRaises(ValueError):
            native_split.plan_isocurve_split((10.0, 0.0), (0.0, 10.0), "U", [(5.0, 5.0)])
        with self.assertRaises(ValueError):
            native_split.plan_isocurve_split((0.0, 10.0), (0.0, 10.0), "U", [])
        # Direction=U requires v strictly interior -> v=0.0 is refused
        with self.assertRaises(ValueError):
            native_split.plan_isocurve_split((0.0, 10.0), (0.0, 10.0), "U", [(5.0, 0.0)])
        # Direction=V requires u strictly interior -> u=10.0 is refused
        with self.assertRaises(ValueError):
            native_split.plan_isocurve_split((0.0, 10.0), (0.0, 10.0), "V", [(10.0, 5.0)])
        with self.assertRaises(ValueError):
            native_split.plan_isocurve_split((0.0, 10.0), (0.0, 10.0), "Both", [(5.0, 0.0)])
        with self.assertRaises(ValueError):
            native_split.plan_isocurve_split((0.0, 10.0), (0.0, 10.0), "U", [(-1.0, 5.0)])
        with self.assertRaises(ValueError):
            native_split.plan_isocurve_split(
                (0.0, 2.0 * math.pi), (0.0, 10.0), "V", [(2.0 * math.pi, 5.0)],
                u_period=2.0 * math.pi,
            )


def _install_mock_r3_if_needed():
    """Minimal in-memory rhino3dm stand-in ONLY for --native-only command tests on Windows."""
    try:
        import rhino3dm  # noqa: F401
        return False
    except ImportError:
        pass
    r3 = types.ModuleType("rhino3dm")

    class _AttrMeta(type):
        def __getattr__(cls, attr):
            val = f"{cls.__name__}.{attr}"
            setattr(cls, attr, val)
            return val

    class _Base(metaclass=_AttrMeta):
        pass

    class Curve(_Base):
        pass

    class Brep(_Base):
        def __init__(self, is_solid=False, faces=1):
            self.IsSolid = is_solid
            self.Faces = [object() for _ in range(faces)]

    class Extrusion(_Base):
        pass

    class Point3d(_Base):
        def __init__(self, x=0.0, y=0.0, z=0.0):
            self.X, self.Y, self.Z = float(x), float(y), float(z)

    class Vector3d(Point3d):
        pass

    class Plane(_Base):
        def __init__(self, *args):
            pass

    class Transform(_Base):
        def __init__(self, v=1.0):
            pass

    class Interval(_Base):
        pass

    class NurbsCurve(Curve):
        pass

    class NurbsSurface(_Base):
        pass

    class PolylineCurve(Curve):
        pass

    class LineCurve(Curve):
        def __init__(self, *args):
            pass

    class ArcCurve(Curve):
        pass

    class Circle(_Base):
        pass

    class Arc(_Base):
        pass

    class Line(_Base):
        pass

    class BoundingBox(_Base):
        pass

    class File3dm(_Base):
        pass

    class ObjectAttributes(_Base):
        pass

    class Mesh(_Base):
        pass

    class Point(_Base):
        pass

    for name, obj in list(locals().items()):
        if not name.startswith("_") and name != "r3":
            setattr(r3, name, obj)

    def _missing_attr(attr):
        cls = type(attr, (_Base,), {})
        setattr(r3, attr, cls)
        return cls

    r3.__getattr__ = _missing_attr
    sys.modules["rhino3dm"] = r3
    return True


class _MockSurface:
    def __init__(self, u_dom=(0.0, 10.0), v_dom=(0.0, 10.0), shrunk=False, faces=1, is_solid=False):
        self.u_dom = u_dom
        self.v_dom = v_dom
        self.shrunk = shrunk
        self.IsSolid = is_solid
        self.Faces = [object() for _ in range(faces)]


class _MockModel:
    def __init__(self):
        self.file = types.SimpleNamespace(Objects=[])

    def object_id_by_name(self, name):
        return None

    def remove_object(self, oid):
        return None


class _MockCtx:
    def __init__(self):
        self.objects = {}
        self.layers = {}
        self.selected = []
        self.undo_records = []
        self._active_record = None
        self.model = _MockModel()

    def add(self, name, geom, layer=0, select=False):
        self.objects[name] = geom
        self.layers[name] = layer
        if select:
            self.selected = [types.SimpleNamespace(name=name)]

    def geom_by_name(self, name):
        return self.objects.get(name)

    def object_by_name(self, name):
        return None

    def selected_objects(self):
        return list(self.selected)

    def select_by_names(self, names):
        self.selected = [types.SimpleNamespace(name=n) for n in names if n in self.objects]

    def begin_undo(self, name):
        self._active_record = {"name": name, "changes": 0, "before": dict(self.objects)}

    def note_change(self, what):
        if self._active_record is not None:
            self._active_record["changes"] += 1

    def end_undo(self):
        if self._active_record is not None and self._active_record["changes"] > 0:
            self.undo_records.append(self._active_record)
        self._active_record = None

    def undo_last(self):
        rec = self.undo_records.pop()
        self.objects = dict(rec["before"])


def _build_mock_command_tests(commands_mod, r3_mod):
    class MockSplitCommandTests(unittest.TestCase):
        """SplitCmd state-machine, option, refusal, and single-Undo tests."""

        def test_split_docstring_does_not_mark_point_isocurve_shrink_unbuilt(self):
            doc = commands_mod.SplitCmd.__doc__ or ""
            self.assertNotIn("Declared, not implemented", doc)
            self.assertIn("Isocurve", doc)
            self.assertIn("Shrink", doc)

        def test_default_prompt_preserves_point_prefix_and_shrink_no(self):
            ctx = _MockCtx()
            ctx.add("L", r3_mod.LineCurve(r3_mod.Point3d(0, 0, 0), r3_mod.Point3d(1, 0, 0)), select=True)
            cmd = commands_mod.SplitCmd()
            msg, done = cmd.begin(ctx)
            self.assertFalse(done)
            self.assertIsNone(msg)
            self.assertTrue(cmd.prompt.startswith("Select cutting objects ( Point"), cmd.prompt)
            self.assertIn("Shrink=No", cmd.prompt)
            self.assertFalse(cmd.opt["Shrink"])

        def test_isocurve_refuses_preselection_errors_and_invalid_targets(self):
            ctx = _MockCtx()
            cmd = commands_mod.SplitCmd()
            cmd.begin(ctx)
            msg, done = cmd.feed("Isocurve", ctx)
            self.assertFalse(done)
            self.assertIn("select the surface to split first", msg.lower())

            # Curve target refused
            ctx = _MockCtx()
            ctx.add("L", r3_mod.LineCurve(r3_mod.Point3d(0, 0, 0), r3_mod.Point3d(1, 0, 0)), select=True)
            cmd = commands_mod.SplitCmd()
            cmd.begin(ctx)
            msg, done = cmd.feed("Isocurve", ctx)
            self.assertFalse(done)
            self.assertIn("surfaces only", msg.lower())

            # Polysurface / solid refused
            ctx = _MockCtx()
            ctx.add("Box", _MockSurface(faces=6, is_solid=True), select=True)
            cmd = commands_mod.SplitCmd()
            cmd.begin(ctx)
            orig_is_single = commands_mod.bridge.is_single_surface
            commands_mod.bridge.is_single_surface = lambda g: (
                not getattr(g, "IsSolid", False) and len(getattr(g, "Faces", ())) == 1
            )
            try:
                msg, done = cmd.feed("Isocurve", ctx)
            finally:
                commands_mod.bridge.is_single_surface = orig_is_single
            self.assertFalse(done)
            self.assertIn("not implemented yet", msg.lower())

        def test_isocurve_direction_shrink_rust_validation_and_single_undo(self):
            ctx = _MockCtx()
            surf = _MockSurface(u_dom=(0.0, 10.0), v_dom=(0.0, 10.0))
            ctx.add("Srf", surf, select=True)

            orig_is_single = commands_mod.bridge.is_single_surface
            orig_split_iso = getattr(commands_mod.bridge, "split_surface_isocurve", None)
            orig_replace = commands_mod._replace_curve
            orig_layer_idx = getattr(commands_mod, "_layer_index_of", None)

            def fake_split_iso(geom, points, direction="U", shrink=False, tolerance=1e-7):
                uvs = [(p[0], p[1]) for p in points]
                plan = native_split.plan_isocurve_split(
                    geom.u_dom, geom.v_dom, direction, uvs, param_tol=0.0
                )
                pieces = []
                if plan.u_params:
                    bounds = [geom.u_dom[0], *plan.u_params, geom.u_dom[1]]
                    for a, b in zip(bounds, bounds[1:]):
                        pieces.append(_MockSurface((a, b) if shrink else geom.u_dom, geom.v_dom, shrunk=shrink))
                if plan.v_params:
                    bounds = [geom.v_dom[0], *plan.v_params, geom.v_dom[1]]
                    if not pieces:
                        for a, b in zip(bounds, bounds[1:]):
                            pieces.append(_MockSurface(geom.u_dom, (a, b) if shrink else geom.v_dom, shrunk=shrink))
                    else:
                        grid = []
                        for piece in pieces:
                            for a, b in zip(bounds, bounds[1:]):
                                grid.append(_MockSurface(piece.u_dom, (a, b) if shrink else geom.v_dom, shrunk=shrink))
                        pieces = grid
                return pieces

            def fake_replace(cctx, name, new_geoms, base="Curve", keep_selection=False):
                cctx.note_change(base)
                cctx.objects.pop(name, None)
                names = []
                for idx, g in enumerate(new_geoms, 1):
                    nm = f"{base}_{idx}"
                    cctx.objects[nm] = g
                    names.append(nm)
                return names

            commands_mod.bridge.is_single_surface = lambda g: isinstance(g, _MockSurface) and len(g.Faces) == 1 and not g.IsSolid
            commands_mod.bridge.split_surface_isocurve = fake_split_iso
            commands_mod._replace_curve = fake_replace
            try:
                # 1. Cancel on empty Enter leaves doc + undo untouched
                cmd = commands_mod.SplitCmd()
                cmd.begin(ctx)
                msg, done = cmd.feed("Isocurve", ctx)
                self.assertFalse(done)
                self.assertEqual(cmd.prompt, "Split point on surface. Press Enter when done ( Direction=U  Shrink=No ):")
                msg, done = cmd.feed("", ctx)
                self.assertTrue(done)
                self.assertEqual(msg, "Split cancelled")
                self.assertEqual(len(ctx.undo_records), 0)

                # 2. Boundary point refused via Rust without modifying doc/undo
                # Default Direction=U (constant v): v=0 lies on the V-boundary -> refused
                ctx.select_by_names(["Srf"])
                cmd = commands_mod.SplitCmd()
                cmd.begin(ctx)
                msg_iso, done_iso = cmd.feed("Isocurve", ctx)
                self.assertIsNone(msg_iso)
                self.assertFalse(done_iso)
                msg_pt, done_pt = cmd.feed("5,0,0", ctx)
                self.assertIsNone(msg_pt)
                self.assertFalse(done_pt)
                msg, done = cmd.feed("", ctx)
                self.assertTrue(done)
                self.assertIn("boundary", msg.lower())
                self.assertIn("Srf", ctx.objects)
                self.assertEqual(len(ctx.undo_records), 0)

                # 3. Direction=Both + Shrink=Yes splits into 4 shrunk pieces in 1 Undo step
                ctx.select_by_names(["Srf"])
                cmd = commands_mod.SplitCmd()
                cmd.begin(ctx)
                msg, done = cmd.feed("Shrink=Yes", ctx)
                self.assertFalse(done)
                msg, done = cmd.feed("Isocurve", ctx)
                self.assertFalse(done)
                self.assertIn("Shrink=Yes", cmd.prompt)
                msg, done = cmd.feed("Direction=Both", ctx)
                self.assertFalse(done)
                self.assertIn("Direction=Both", cmd.prompt)
                msg, done = cmd.feed("4,6,0", ctx)
                self.assertFalse(done)
                msg, done = cmd.feed("", ctx)
                self.assertTrue(done)
                self.assertIn("4 pieces", msg)
                self.assertNotIn("Srf", ctx.objects)
                self.assertEqual(len(ctx.objects), 4)
                self.assertTrue(all(p.shrunk for p in ctx.objects.values()))
                self.assertEqual(len(ctx.undo_records), 1)
                self.assertEqual(ctx.undo_records[0]["name"], "Split")
                ctx.undo_last()
                self.assertIn("Srf", ctx.objects)
                self.assertEqual(len(ctx.objects), 1)
            finally:
                commands_mod.bridge.is_single_surface = orig_is_single
                commands_mod.bridge.split_surface_isocurve = orig_split_iso
                commands_mod._replace_curve = orig_replace
                if orig_layer_idx is not None:
                    commands_mod._layer_index_of = orig_layer_idx

        def test_surface_pick_target_and_replace_curve_rollback(self):
            ctx = _MockCtx()
            ctx.add("Srf", _MockSurface(), select=True)
            orig_is_single = commands_mod.bridge.is_single_surface
            commands_mod.bridge.is_single_surface = lambda g: isinstance(g, _MockSurface)
            try:
                cmd = commands_mod.SplitCmd()
                self.assertIsNone(cmd.surface_pick_target())
                cmd.begin(ctx)
                self.assertIsNone(cmd.surface_pick_target())
                cmd.feed("Isocurve", ctx)
                self.assertEqual(cmd.surface_pick_target(), "Srf")
                cmd.feed("Direction", ctx)  # pending_option active
                self.assertIsNone(cmd.surface_pick_target())
            finally:
                commands_mod.bridge.is_single_surface = orig_is_single

            # Verify _replace_curve retains source and removes partial pieces on failure.
            removed_oids = []

            class _AtomicModel(_MockModel):
                def __init__(self):
                    super().__init__()
                    self.oid = "orig-oid"
                    self.objects = {"orig-oid": "Srf"}

                def object_id_by_name(self, name):
                    return self.oid if name == "Srf" and self.oid in self.objects else None

                def remove_object(self, oid):
                    removed_oids.append(oid)
                    self.objects.pop(oid, None)

            class _FailingCtx(_MockCtx):
                def __init__(self):
                    super().__init__()
                    self.model = _AtomicModel()
                    self.calls = 0

                def add_geometry(self, geom, base_name, layer_index=None):
                    self.calls += 1
                    if self.calls == 2:
                        raise RuntimeError("simulated display failure")
                    oid = f"new-{self.calls}"
                    self.model.objects[oid] = f"{base_name}_{self.calls}"
                    return oid, f"{base_name}_{self.calls}"

            fctx = _FailingCtx()
            fctx.add("Srf", _MockSurface())
            with self.assertRaises(RuntimeError):
                commands_mod._replace_curve(fctx, "Srf", [_MockSurface(), _MockSurface()], base="Surface")
            self.assertIn("orig-oid", fctx.model.objects)
            self.assertEqual(removed_oids, ["new-1"])

        def test_cutter_split_forwards_shrink_option(self):
            ctx = _MockCtx()
            ctx.add("Srf", _MockSurface(), select=True)
            ctx.add("Cut", r3_mod.LineCurve(r3_mod.Point3d(0, 0, 0), r3_mod.Point3d(1, 0, 0)))
            calls = []

            orig_is_single = commands_mod.bridge.is_single_surface
            orig_split_srf = commands_mod.bridge.split_surface
            orig_replace = commands_mod._replace_curve

            def fake_split_srf(g, cutters, direction=None, shrink=False):
                calls.append(shrink)
                return [_MockSurface(shrunk=shrink), _MockSurface(shrunk=shrink)], ["ok"]

            def fake_replace(cctx, name, new_geoms, base="Curve", keep_selection=False):
                cctx.note_change(base)
                cctx.objects.pop(name, None)
                for idx, g in enumerate(new_geoms, 1):
                    cctx.objects[f"{base}_{idx}"] = g
                return [f"{base}_{idx}" for idx in range(1, len(new_geoms) + 1)]

            commands_mod.bridge.is_single_surface = lambda g: isinstance(g, _MockSurface)
            commands_mod.bridge.split_surface = fake_split_srf
            commands_mod._replace_curve = fake_replace
            try:
                cmd = commands_mod.SplitCmd()
                cmd.begin(ctx)
                cmd.feed("Cut", ctx)
                msg, done = cmd.feed("", ctx)
                self.assertTrue(done)
                self.assertEqual(calls, [False])

                ctx2 = _MockCtx()
                ctx2.add("Srf", _MockSurface(), select=True)
                ctx2.add("Cut", r3_mod.LineCurve(r3_mod.Point3d(0, 0, 0), r3_mod.Point3d(1, 0, 0)))
                cmd2 = commands_mod.SplitCmd()
                cmd2.begin(ctx2)
                cmd2.feed("Shrink=Yes", ctx2)
                cmd2.feed("Cut", ctx2)
                msg2, done2 = cmd2.feed("", ctx2)
                self.assertTrue(done2)
                self.assertEqual(calls, [False, True])
            finally:
                commands_mod.bridge.is_single_surface = orig_is_single
                commands_mod.bridge.split_surface = orig_split_srf
                commands_mod._replace_curve = orig_replace

    return MockSplitCommandTests


def _build_full_sdk_tests():
    import rhino3dm as r3
    from narwhal3d import bridge, commands, kernel, model, undo
    from narwhal3d.kernel import occt_backend as ob

    class _Ctx:
        def __init__(self):
            self.model = model.NarwhalModel()
            self.undo = undo.UndoStack()
            self._selected = []
            self._seq = 0

        def add(self, geom, name, select=False):
            oid, _attrs = self.model.add_object(geom, name=name)
            if select:
                self._selected = [types.SimpleNamespace(name=name)]
            return oid

        def add_geometry(self, geom, base_name, layer_index=None):
            self._seq += 1
            display = f"{base_name}_{self._seq}"
            oid, _attrs = self.model.add_object(geom, name=display, layer_index=layer_index)
            return oid, display

        def geom_by_name(self, name):
            for fobj in self.model.file.Objects:
                if (fobj.Attributes.Name or "").lower() == (name or "").lower():
                    return fobj.Geometry
            return None

        def object_by_name(self, name):
            return None

        def selected_objects(self):
            return list(self._selected)

        def select_by_names(self, names):
            self._selected = [types.SimpleNamespace(name=n) for n in names]

        def begin_undo(self, name):
            return self.undo.begin(name)

        def note_change(self, _what=None):
            self.undo.capture(self.model.snapshot())

        def end_undo(self):
            return self.undo.end()

    def _drive(cmd_name, inputs, ctx, select=()):
        ctx.select_by_names(select)
        cmd = type(commands.COMMANDS[cmd_name])()
        msg, done = cmd.begin(ctx)
        for line in inputs:
            if done:
                break
            msg, done = cmd.feed(line, ctx)
        return cmd, msg, done

    def _make_nurbs_patch():
        # order=3 (degree 2), cv_count=4 -> OpenNURBS knot count is order + cv_count - 2 = 5.
        srf = r3.NurbsSurface.Create(3, False, 3, 3, 4, 4)
        for i in range(4):
            for j in range(4):
                x = i * (10.0 / 3.0)
                y = j * (10.0 / 3.0)
                z = 1.5 if (1 <= i <= 2 and 1 <= j <= 2) else 0.0
                srf.Points[i, j] = r3.Point4d(x, y, z, 1.0)
        for knots in (srf.KnotsU, srf.KnotsV):
            for idx, val in enumerate((0.0, 0.0, 5.0, 10.0, 10.0)):
                knots[idx] = val
        return r3.Brep.CreateFromSurface(srf)

    class FullSdkSurfaceSplitTests(unittest.TestCase):
        """End-to-end OCCT + NarwhalModel tests for Split Isocurve and Shrink."""

        def test_planar_surface_uv_convention_bboxes_strict(self):
            # Asymmetric planar patch [0, 10] x [0, 6] (u along X, v along Y) split at (3, 1, 0):
            # - Direction=U cuts along the U isocurve (u varies, v=1 -> y=1), producing:
            #   bottom [0..10] x [0..1] (area 10) and top [0..10] x [1..6] (area 50).
            # - Direction=V cuts along the V isocurve (v varies, u=3 -> x=3), producing:
            #   left [0..3] x [0..6] (area 18) and right [3..10] x [0..6] (area 42).
            # Swapping U and V fails both bounding-box and area checks.
            ctx_u = _Ctx()
            rect_u = bridge.make_rectangle((0, 0, 0), (10, 6, 0))
            ctx_u.add(bridge.make_planar_srf([rect_u])[0], "PlanarU")
            _cu, msg_u, done_u = _drive(
                "split", ["Isocurve", "Direction=U", "3,1,0", ""], ctx_u, select=["PlanarU"]
            )
            self.assertTrue(done_u, msg_u)
            objs_u = list(ctx_u.model.file.Objects)
            self.assertEqual(len(objs_u), 2)
            boxes_u = sorted(
                (ob.tight_bbox(bridge.planar_face_shape(o.Geometry)),
                 ob.mass_properties(bridge.planar_face_shape(o.Geometry), solid=False)["area"])
                for o in objs_u
            )
            # Bottom piece: x in [0, 10], y in [0, 1], area 10
            (bmin, bmax), barea = boxes_u[0]
            self.assertAlmostEqual(bmin[0], 0.0, places=5)
            self.assertAlmostEqual(bmax[0], 10.0, places=5)
            self.assertAlmostEqual(bmin[1], 0.0, places=5)
            self.assertAlmostEqual(bmax[1], 1.0, places=5)
            self.assertAlmostEqual(barea, 10.0, places=5)
            # Top piece: x in [0, 10], y in [1, 6], area 50
            (tmin, tmax), tarea = boxes_u[1]
            self.assertAlmostEqual(tmin[0], 0.0, places=5)
            self.assertAlmostEqual(tmax[0], 10.0, places=5)
            self.assertAlmostEqual(tmin[1], 1.0, places=5)
            self.assertAlmostEqual(tmax[1], 6.0, places=5)
            self.assertAlmostEqual(tarea, 50.0, places=5)

            ctx_v = _Ctx()
            rect_v = bridge.make_rectangle((0, 0, 0), (10, 6, 0))
            ctx_v.add(bridge.make_planar_srf([rect_v])[0], "PlanarV")
            _cv, msg_v, done_v = _drive(
                "split", ["Isocurve", "Direction=V", "3,1,0", ""], ctx_v, select=["PlanarV"]
            )
            self.assertTrue(done_v, msg_v)
            objs_v = list(ctx_v.model.file.Objects)
            self.assertEqual(len(objs_v), 2)
            boxes_v = sorted(
                (ob.tight_bbox(bridge.planar_face_shape(o.Geometry)),
                 ob.mass_properties(bridge.planar_face_shape(o.Geometry), solid=False)["area"])
                for o in objs_v
            )
            # Left piece: x in [0, 3], y in [0, 6], area 18
            (lmin, lmax), larea = boxes_v[0]
            self.assertAlmostEqual(lmin[0], 0.0, places=5)
            self.assertAlmostEqual(lmax[0], 3.0, places=5)
            self.assertAlmostEqual(lmin[1], 0.0, places=5)
            self.assertAlmostEqual(lmax[1], 6.0, places=5)
            self.assertAlmostEqual(larea, 18.0, places=5)
            # Right piece: x in [3, 10], y in [0, 6], area 42
            (rmin, rmax), rarea = boxes_v[1]
            self.assertAlmostEqual(rmin[0], 3.0, places=5)
            self.assertAlmostEqual(rmax[0], 10.0, places=5)
            self.assertAlmostEqual(rmin[1], 0.0, places=5)
            self.assertAlmostEqual(rmax[1], 6.0, places=5)
            self.assertAlmostEqual(rarea, 42.0, places=5)

        def test_planar_surface_isocurve_u_v_both_exact_and_single_undo(self):
            ctx = _Ctx()
            rect = bridge.make_rectangle((0, 0, 0), (10, 10, 0))
            srf = bridge.make_planar_srf([rect])[0]
            ctx.add(srf, "Planar")
            cmd, msg, done = _drive(
                "split", ["Isocurve", "Direction=Both", "4,7,0", ""], ctx, select=["Planar"]
            )
            self.assertTrue(done, msg)
            objs = list(ctx.model.file.Objects)
            self.assertEqual(len(objs), 4)
            total_area = 0.0
            for obj in objs:
                self.assertFalse(kernel.looks_tessellated(obj.Geometry))
                face = bridge.planar_face_shape(obj.Geometry)
                self.assertIsNotNone(face)
                self.assertEqual(ob.face_types(face), {"PLANE": 1})
                total_area += ob.mass_properties(face, solid=False)["area"]
            self.assertAlmostEqual(total_area, 100.0, places=6)
            # Single Undo restores original Planar surface
            self.assertTrue(ctx.undo.can_undo)
            ctx.undo.undo(ctx.model.snapshot(), restore=ctx.model.restore)
            self.assertFalse(ctx.undo.can_undo)
            self.assertIsNotNone(ctx.geom_by_name("Planar"))

        def test_curved_nurbs_patch_isocurve_shrink_vs_no_shrink_and_recipe_rebuild(self):
            from OCP.BRep import BRep_Tool
            from OCP.BRepTools import BRepTools

            # Default Direction=U at (4, 3, 0) splits along constant v=3 (U isocurve).
            # Shrink=No keeps full [0, 10] underlying V bounds on each piece.
            ctx_no = _Ctx()
            patch_no = _make_nurbs_patch()
            ctx_no.add(patch_no, "Patch")
            _cmd, msg_no, done_no = _drive(
                "split", ["Isocurve", "4,3,0", ""], ctx_no, select=["Patch"]
            )
            self.assertTrue(done_no, msg_no)
            objs_no = list(ctx_no.model.file.Objects)
            self.assertEqual(len(objs_no), 2)
            for obj in objs_no:
                self.assertFalse(kernel.looks_tessellated(obj.Geometry))
                master = kernel.master_of(obj.Geometry)
                self.assertIsNotNone(master)
                self.assertEqual(ob.face_types(master), {"BSPLINE": 1})
                face = ob.unique_faces(master)[0]
                _su0, _su1, sv0, sv1 = BRep_Tool.Surface_s(face).Bounds()
                self.assertAlmostEqual(sv0, 0.0, places=5)
                self.assertAlmostEqual(sv1, 10.0, places=5)

            # Shrink=Yes shrinks each piece's underlying surface UV bounds to its trim bounds
            ctx_yes = _Ctx()
            patch_yes = _make_nurbs_patch()
            ctx_yes.add(patch_yes, "Patch")
            _cmd2, msg_yes, done_yes = _drive(
                "split", ["Shrink=Yes", "Isocurve", "4,3,0", ""], ctx_yes, select=["Patch"]
            )
            self.assertTrue(done_yes, msg_yes)
            objs_yes = list(ctx_yes.model.file.Objects)
            self.assertEqual(len(objs_yes), 2)
            area_sum = 0.0
            for obj in objs_yes:
                self.assertFalse(kernel.looks_tessellated(obj.Geometry))
                master = kernel.master_of(obj.Geometry)
                self.assertIsNotNone(master)
                self.assertEqual(ob.face_types(master), {"BSPLINE": 1})
                face = ob.unique_faces(master)[0]
                tu0, tu1, tv0, tv1 = BRepTools.UVBounds_s(face)
                su0, su1, sv0, sv1 = BRep_Tool.Surface_s(face).Bounds()
                self.assertAlmostEqual(su0, tu0, places=5)
                self.assertAlmostEqual(su1, tu1, places=5)
                self.assertAlmostEqual(sv0, tv0, places=5)
                self.assertAlmostEqual(sv1, tv1, places=5)
                self.assertLess(sv1 - sv0, 9.5)
                rebuilt = ob.from_recipe(kernel.recipe_of(obj.Geometry))
                rface = ob.unique_faces(rebuilt)[0]
                rsu0, rsu1, rsv0, rsv1 = BRep_Tool.Surface_s(rface).Bounds()
                self.assertAlmostEqual(rsu0, su0, places=5)
                self.assertAlmostEqual(rsu1, su1, places=5)
                self.assertAlmostEqual(rsv0, sv0, places=5)
                self.assertAlmostEqual(rsv1, sv1, places=5)
                area_sum += ob.mass_properties(master, solid=False)["area"]

            orig_face, _ = bridge.surface_face_shape(_make_nurbs_patch())
            orig_area = ob.mass_properties(orig_face, solid=False)["area"]
            self.assertAlmostEqual(area_sum, orig_area, places=4)

        def test_cylinder_isocurve_split_preserves_analytic_cylinder_and_shrinks(self):
            from OCP.BRep import BRep_Tool
            from OCP.BRepTools import BRepTools
            from OCP.TopAbs import TopAbs_EDGE, TopAbs_FORWARD, TopAbs_REVERSED
            from OCP.TopExp import TopExp_Explorer
            from OCP.TopoDS import TopoDS

            cyl = bridge.make_revolve(
                bridge.make_line((5, 0, 0), (5, 0, 10)), (0, 0, 0), (0, 0, 1)
            )
            ctx = _Ctx()
            ctx.add(cyl, "Cyl")
            # U-isocurve (u varies around circle, constant v at z=4) splits cylinder into two rings
            _cmd, msg, done = _drive(
                "split", ["Isocurve", "Direction=U", "Shrink=Yes", "5,0,4", ""],
                ctx, select=["Cyl"],
            )
            self.assertTrue(done, msg)
            objs = list(ctx.model.file.Objects)
            self.assertEqual(len(objs), 2)
            for obj in objs:
                master = kernel.master_of(obj.Geometry)
                self.assertEqual(ob.face_types(master), {"CYLINDER": 1})
                face = ob.unique_faces(master)[0]
                ff = TopoDS.Face(face.Oriented(TopAbs_FORWARD))
                tu0, tu1, tv0, tv1 = BRepTools.UVBounds_s(face)
                su0, su1, sv0, sv1 = BRep_Tool.Surface_s(face).Bounds()
                self.assertAlmostEqual(sv0, tv0, places=5)
                self.assertAlmostEqual(sv1, tv1, places=5)
                self.assertAlmostEqual(su0, tu0, places=5)
                self.assertAlmostEqual(su1, tu1, places=5)
                # Every boundary edge (including seam edges) must keep valid pcurves.
                exp = TopExp_Explorer(ff, TopAbs_EDGE)
                while exp.More():
                    edge = TopoDS.Edge(exp.Current())
                    exp.Next()
                    first, last = BRep_Tool.Range_s(edge)
                    if BRep_Tool.IsClosed_s(edge, ff):
                        self.assertIsNotNone(BRep_Tool.CurveOnSurface_s(
                            TopoDS.Edge(edge.Oriented(TopAbs_FORWARD)), ff, first, last))
                        self.assertIsNotNone(BRep_Tool.CurveOnSurface_s(
                            TopoDS.Edge(edge.Oriented(TopAbs_REVERSED)), ff, first, last))
                    else:
                        self.assertIsNotNone(BRep_Tool.CurveOnSurface_s(edge, ff, first, last))

            # Replay Shrink=Yes piece natively and confirm shrunk bounds survive save/reload.
            piece_geom = objs[0].Geometry
            recipe = kernel.recipe_of(piece_geom)
            rebuilt = ob.from_recipe(recipe)
            rface = ob.unique_faces(rebuilt)[0]
            rtu0, rtu1, rtv0, rtv1 = BRepTools.UVBounds_s(rface)
            rsu0, rsu1, rsv0, rsv1 = BRep_Tool.Surface_s(rface).Bounds()
            self.assertAlmostEqual(rsu0, rtu0, places=5)
            self.assertAlmostEqual(rsu1, rtu1, places=5)
            self.assertAlmostEqual(rsv0, rtv0, places=5)
            self.assertAlmostEqual(rsv1, rtv1, places=5)

            # Translated cylindrical face shrunk natively must preserve exact world bbox.
            translated_recipe = dict(recipe)
            translated_recipe["xform"] = [
                1, 0, 0, 10,
                0, 1, 0, 0,
                0, 0, 1, 0,
                0, 0, 0, 1,
            ]
            rebuilt_moved = ob.from_recipe(translated_recipe)
            unshrunk_moved = ob.from_recipe(dict(translated_recipe, shrink=False))
            for pt_a, pt_b in zip(ob.tight_bbox(rebuilt_moved), ob.tight_bbox(unshrunk_moved)):
                for a, b in zip(pt_a, pt_b):
                    self.assertAlmostEqual(a, b, places=5)

        def test_cutter_split_with_shrink_yes_on_curved_surface(self):
            from OCP.BRep import BRep_Tool
            from OCP.BRepTools import BRepTools

            ctx = _Ctx()
            ctx.add(_make_nurbs_patch(), "Patch")
            ctx.add(bridge.make_line((4, -1, 0), (4, 11, 0)), "Cut")
            _cmd, msg, done = _drive(
                "split", ["Shrink=Yes", "Cut", ""], ctx, select=["Patch"]
            )
            self.assertTrue(done, msg)
            objs = [o for o in ctx.model.file.Objects if o.Attributes.Name != "Cut"]
            self.assertEqual(len(objs), 2)
            for obj in objs:
                master = kernel.master_of(obj.Geometry)
                self.assertEqual(ob.face_types(master), {"BSPLINE": 1})
                face = ob.unique_faces(master)[0]
                tu0, tu1, _, _ = BRepTools.UVBounds_s(face)
                su0, su1, _, _ = BRep_Tool.Surface_s(face).Bounds()
                self.assertAlmostEqual(su0, tu0, places=5)
                self.assertAlmostEqual(su1, tu1, places=5)
                self.assertLess(su1 - su0, 9.5)
                # Native replay of split_piece with shrink=true preserves shrunk bounds
                rebuilt = ob.from_recipe(kernel.recipe_of(obj.Geometry))
                rface = ob.unique_faces(rebuilt)[0]
                rsu0, rsu1, _, _ = BRep_Tool.Surface_s(rface).Bounds()
                self.assertAlmostEqual(rsu0, su0, places=5)
                self.assertAlmostEqual(rsu1, su1, places=5)

        def test_refusals_for_non_surface_polysurface_boundary_and_out_of_domain(self):
            ctx = _Ctx()
            ctx.add(bridge.make_box((0, 0, 0), (4, 4, 0), 4.0), "Box")
            _c, msg, done = _drive("split", ["Isocurve"], ctx, select=["Box"])
            self.assertFalse(done)
            self.assertIn("not implemented yet", msg.lower())

            ctx2 = _Ctx()
            srf = bridge.make_planar_srf([bridge.make_rectangle((0, 0, 0), (10, 10, 0))])[0]
            ctx2.add(srf, "Planar")
            # Default Direction=U (constant v): (5, 0, 0) lies on V-boundary -> refused
            _c2, msg2, done2 = _drive(
                "split", ["Isocurve", "5,0,0", ""], ctx2, select=["Planar"]
            )
            self.assertTrue(done2)
            self.assertIn("boundary", msg2.lower())
            self.assertIsNotNone(ctx2.geom_by_name("Planar"))

            _c3, msg3, done3 = _drive(
                "split", ["Isocurve", "25,5,0", ""], ctx2, select=["Planar"]
            )
            self.assertTrue(done3)
            self.assertIn("outside", msg3.lower())
            self.assertIsNotNone(ctx2.geom_by_name("Planar"))

    return FullSdkSurfaceSplitTests


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--native-only",
        action="store_true",
        help="Run deterministic pure-core Rust DLL and mocked SplitCmd tests (for hosts without rhino3dm).",
    )
    args = parser.parse_args()

    suite = unittest.TestSuite()
    suite.addTests(unittest.defaultTestLoader.loadTestsFromTestCase(NativeIsocurvePlanTests))

    if args.native_only:
        mocked = _install_mock_r3_if_needed()
        import rhino3dm as r3_mod
        import narwhal3d.commands as commands_mod
        suite.addTests(
            unittest.defaultTestLoader.loadTestsFromTestCase(
                _build_mock_command_tests(commands_mod, r3_mod)
            )
        )
        if mocked:
            print("NOTE: --native-only selected; OCCT/rhino3dm surface-split tests were NOT run.")
    else:
        try:
            import rhino3dm  # noqa: F401
            import OCP  # noqa: F401
        except ImportError as exc:
            raise SystemExit(
                f"rhino3dm and OCP are required for full surface-split tests ({exc}); "
                "pass --native-only for Rust DLL + mocked SplitCmd tests"
            ) from exc
        import rhino3dm as r3_mod
        import narwhal3d.commands as commands_mod
        suite.addTests(
            unittest.defaultTestLoader.loadTestsFromTestCase(
                _build_mock_command_tests(commands_mod, r3_mod)
            )
        )
        suite.addTests(
            unittest.defaultTestLoader.loadTestsFromTestCase(_build_full_sdk_tests())
        )

    result = unittest.TextTestRunner(verbosity=2).run(suite)
    if not result.wasSuccessful():
        raise SystemExit(1)


if __name__ == "__main__":
    main()
