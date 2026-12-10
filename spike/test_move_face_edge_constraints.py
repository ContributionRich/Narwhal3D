"""Parity, FFI boundary, command-flow, refusal, and Undo tests for Issue #57.

Covers:
1. Direct C ABI and ``narwhal3d.native_solid_constraints`` tests against the
   compiled ``narwhal_pure_core`` shared library (no Python fallback).
2. ``MoveEdgeCmd`` ``DirectionConstraint`` values (``FirstFaceNormal``,
   ``SecondFaceNormal``, ``AverageFacesNormal``) including deterministic face
   ordering, refusals, and single-step Undo.
3. ``MoveFaceCmd`` ``ToBoundary`` mode (single-face boundary, multi-face solid
   with point pick / ``pick_face`` / sub-object selection, inward/outward/oblique
   moves, refusals, ``preview_wires`` safety, and single-step Undo).
4. Full OCCT exact B-rep / airtightness / recipe round-trip checks when
   ``rhino3dm`` and ``occt_backend`` are available.
"""
from __future__ import annotations

import ctypes
import importlib.util
import math
import os
from pathlib import Path
import random
import sys
import tempfile
import types
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
pkg = types.ModuleType("narwhal3d")
pkg.__path__ = [str(ROOT / "narwhal3d")]
pkg.__package__ = "narwhal3d"
sys.modules["narwhal3d"] = pkg

from narwhal3d import native_solid_constraints  # noqa: E402

try:
    import rhino3dm as r3
    _HAVE_RHINO3DM = True
except ImportError:
    r3 = None
    _HAVE_RHINO3DM = False


def _load_pkg_module(name, rel):
    full = f"narwhal3d.{name}"
    if full in sys.modules:
        return sys.modules[full]
    spec = importlib.util.spec_from_file_location(full, ROOT / rel)
    mod = importlib.util.module_from_spec(spec)
    sys.modules[full] = mod
    spec.loader.exec_module(mod)
    return mod


def _oracle_edge_constrain(mode, disp, normals):
    """Independent test-only reference oracle for MoveEdge normal constraints."""
    def unit(v):
        mag = math.sqrt(sum(c * c for c in v))
        if mag <= 1e-12:
            raise ValueError("degenerate")
        return tuple(c / mag for c in v)

    if mode == "FirstFaceNormal":
        if not normals:
            raise ValueError("no faces")
        if normals[0] is None:
            raise ValueError("curved")
        axis = unit(normals[0])
    elif mode == "SecondFaceNormal":
        if len(normals) < 2:
            raise ValueError("fewer than 2")
        if normals[1] is None:
            raise ValueError("curved")
        axis = unit(normals[1])
    elif mode == "AverageFacesNormal":
        if len(normals) < 2:
            raise ValueError("fewer than 2")
        if normals[0] is None or normals[1] is None:
            raise ValueError("curved")
        u1 = unit(normals[0])
        u2 = unit(normals[1])
        s = tuple(u1[i] + u2[i] for i in range(3))
        if math.sqrt(sum(c * c for c in s)) <= 1e-9:
            raise ValueError("opposing")
        axis = unit(s)
    else:
        raise ValueError(mode)
    d = sum(disp[i] * axis[i] for i in range(3))
    if abs(d) <= 1e-14 * max(1.0, math.sqrt(sum(c * c for c in disp))):
        return (0.0, 0.0, 0.0)
    return tuple(axis[i] * d for i in range(3))


def _oracle_face_to_boundary(fo, fn, bo, bn):
    """Independent test-only reference oracle for parallel-plane MoveFace ToBoundary."""
    def unit(v):
        mag = math.sqrt(sum(c * c for c in v))
        if mag <= 1e-12:
            raise ValueError("degenerate")
        return tuple(c / mag for c in v)

    uf = unit(fn)
    ub = unit(bn)
    denom = sum(uf[i] * ub[i] for i in range(3))
    if abs(denom) <= 1e-9:
        raise ValueError("parallel")
    cx = uf[1] * ub[2] - uf[2] * ub[1]
    cy = uf[2] * ub[0] - uf[0] * ub[2]
    cz = uf[0] * ub[1] - uf[1] * ub[0]
    if math.sqrt(cx * cx + cy * cy + cz * cz) > 1e-6:
        raise ValueError("tilted")
    t = sum((bo[i] - fo[i]) * ub[i] for i in range(3)) / denom
    if abs(t) <= 1e-12:
        raise ValueError("zero")
    return tuple(uf[i] * t for i in range(3))


class SolidConstraintsNativeTests(unittest.TestCase):
    def setUp(self):
        native_solid_constraints._reset_for_tests()

    def assertVecAlmostEqual(self, actual, expected, tol=1e-12):
        self.assertEqual(len(actual), 3)
        for i in range(3):
            self.assertAlmostEqual(actual[i], expected[i], delta=tol)

    def test_edge_constraints_match_oracle_across_deterministic_and_random_inputs(self):
        rng = random.Random(20261208)
        cases = [
            ("FirstFaceNormal", (2.0, -3.0, 4.0), [(0.0, -2.0, 0.0), (0.0, 0.0, 3.0)]),
            ("SecondFaceNormal", (2.0, -3.0, 4.0), [(0.0, -2.0, 0.0), (0.0, 0.0, 3.0)]),
            ("AverageFacesNormal", (2.0, -3.0, 4.0), [(0.0, -2.0, 0.0), (0.0, 0.0, 3.0)]),
            ("FirstFaceNormal", (1.0, 2.0, 3.0), [(0.0, 0.0, 1.0)]),
            ("FirstFaceNormal", (1.0, 2.0, 3.0), [(0.0, 0.0, 1.0), None]),
            ("FirstFaceNormal", (5.0, -2.0, 0.0), [(0.0, 0.0, 1.0), (1.0, 0.0, 0.0)]),
        ]
        for _ in range(25):
            n1 = (rng.uniform(-5, 5), rng.uniform(-5, 5), rng.uniform(0.5, 5))
            n2 = (rng.uniform(-5, 5), rng.uniform(-5, 5), rng.uniform(0.5, 5))
            disp = (rng.uniform(-10, 10), rng.uniform(-10, 10), rng.uniform(-10, 10))
            for mode in ("FirstFaceNormal", "SecondFaceNormal", "AverageFacesNormal"):
                cases.append((mode, disp, [n1, n2]))

        for mode, disp, normals in cases:
            with self.subTest(mode=mode, disp=disp, normals=normals):
                before = native_solid_constraints._native_calls
                got = native_solid_constraints.move_edge_constrain(mode, disp, normals)
                self.assertEqual(native_solid_constraints._native_calls, before + 1)
                expected = _oracle_edge_constrain(mode, disp, normals)
                self.assertVecAlmostEqual(got, expected)

    def test_edge_constraint_refuses_missing_curved_opposing_and_ambiguous_faces(self):
        disp = (1.0, 2.0, 3.0)
        for bad_args in (
            ("FirstFaceNormal", disp, []),
            ("SecondFaceNormal", disp, [(0.0, 0.0, 1.0)]),
            ("AverageFacesNormal", disp, [(0.0, 0.0, 1.0)]),
            ("FirstFaceNormal", disp, [None, (0.0, 0.0, 1.0)]),
            ("SecondFaceNormal", disp, [(0.0, 0.0, 1.0), None]),
            ("AverageFacesNormal", disp, [(0.0, 0.0, 1.0), None]),
            ("AverageFacesNormal", disp, [(0.0, 0.0, 1.0), (0.0, 0.0, -1.0)]),
            ("FirstFaceNormal", disp, [(0.0, 0.0, 0.0), (0.0, 0.0, 1.0)]),
            ("FirstFaceNormal", disp, [(1.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, 1.0)]),
        ):
            with self.subTest(bad_args=bad_args):
                with self.assertRaises(ValueError):
                    native_solid_constraints.move_edge_constrain(*bad_args)

    def test_face_to_boundary_matches_oracle_and_refuses_invalid_boundaries(self):
        cases = [
            ((2.0, 2.0, 3.0), (0.0, 0.0, 1.0), (2.0, 2.0, 7.5), (0.0, 0.0, -2.0)),
            ((2.0, 2.0, 10.0), (0.0, 0.0, 1.0), (2.0, 2.0, 6.0), (0.0, 0.0, 1.0)),
            ((3.0, 2.0, 2.0), (1.0, 0.0, 0.0), (8.5, 2.0, 2.0), (-1.0, 0.0, 0.0)),
        ]
        for fo, fn, bo, bn in cases:
            with self.subTest(fo=fo, fn=fn, bo=bo, bn=bn):
                before = native_solid_constraints._native_calls
                got = native_solid_constraints.move_face_to_boundary(fo, fn, bo, bn)
                self.assertEqual(native_solid_constraints._native_calls, before + 1)
                self.assertVecAlmostEqual(got, _oracle_face_to_boundary(fo, fn, bo, bn))

        # 30-degree tilted plane through (2, 2, 6): refused explicitly as tilted / not implemented yet.
        tilt_rad = math.radians(30.0)
        with self.assertRaises(ValueError) as tilted_err:
            native_solid_constraints.move_face_to_boundary(
                (2.0, 2.0, 3.0), (0.0, 0.0, 1.0),
                (2.0, 2.0, 6.0), (0.0, -math.sin(tilt_rad), math.cos(tilt_rad)),
            )
        self.assertIn("tilted", str(tilted_err.exception))
        self.assertIn("not implemented yet", str(tilted_err.exception))

        with self.assertRaises(ValueError):
            native_solid_constraints.move_face_to_boundary(
                (0.0, 0.0, 0.0), (0.0, 0.0, 1.0),
                (0.0, 0.0, 5.0), (0.0, 0.0, 1.0),
                face_planar=False,
            )
        with self.assertRaises(ValueError):
            native_solid_constraints.move_face_to_boundary(
                (0.0, 0.0, 0.0), (0.0, 0.0, 1.0),
                (0.0, 0.0, 5.0), (0.0, 0.0, 1.0),
                boundary_planar=False,
            )
        with self.assertRaises(ValueError):
            native_solid_constraints.move_face_to_boundary(
                (0.0, 0.0, 0.0), (0.0, 0.0, 1.0),
                (5.0, 0.0, 0.0), (1.0, 0.0, 0.0),
            )
        with self.assertRaises(ValueError):
            native_solid_constraints.move_face_to_boundary(
                (2.0, 2.0, 3.0), (0.0, 0.0, 1.0),
                (2.0, 2.0, 3.0), (0.0, 0.0, 1.0),
            )

    def test_c_abi_rejects_overlap_non_finite_and_preserves_output_on_error(self):
        edge_fn, face_fn = native_solid_constraints._binding()
        sentinel = native_solid_constraints._SENTINEL_F64

        disp = (ctypes.c_double * 3)(1.0, 2.0, 3.0)
        norms = (ctypes.c_double * 6)(0.0, 1.0, 0.0, 0.0, 0.0, 1.0)
        flags = (ctypes.c_uint8 * 2)(1, 1)
        out = (ctypes.c_double * 3)(sentinel, sentinel, sentinel)

        # Overlap between displacement and out must fail with -1 without touching out.
        rc_overlap = edge_fn(1, disp, norms, flags, 2, disp)
        self.assertEqual(rc_overlap, -1)
        self.assertEqual(list(disp), [1.0, 2.0, 3.0])

        # Semantic error must leave out untouched at sentinel.
        rc_one = edge_fn(2, disp, norms, flags, 1, out)
        self.assertEqual(rc_one, 3)
        self.assertEqual(list(out), [sentinel, sentinel, sentinel])

        # Tilted boundary (code 6), overlap (-1), and NaN (-1) leave out untouched.
        fo = (ctypes.c_double * 3)(2.0, 2.0, 3.0)
        fn = (ctypes.c_double * 3)(0.0, 0.0, 1.0)
        bo = (ctypes.c_double * 3)(2.0, 2.0, 8.0)
        bn_tilted = (ctypes.c_double * 3)(0.0, -0.5, math.sqrt(3.0) / 2.0)
        rc_tilted = face_fn(1, fo, fn, 1, bo, bn_tilted, out)
        self.assertEqual(rc_tilted, 6)
        self.assertEqual(list(out), [sentinel, sentinel, sentinel])

        bn_par = (ctypes.c_double * 3)(0.0, 0.0, 1.0)
        rc_face_overlap = face_fn(1, fo, fn, 1, bo, bn_par, bo)
        self.assertEqual(rc_face_overlap, -1)
        self.assertEqual(list(bo), [2.0, 2.0, 8.0])

        bo_nan = (ctypes.c_double * 3)(0.0, 0.0, math.nan)
        rc_nan = face_fn(1, fo, fn, 1, bo_nan, bn_par, out)
        self.assertEqual(rc_nan, -1)
        self.assertEqual(list(out), [sentinel, sentinel, sentinel])

    def test_missing_or_stale_native_library_refuses_without_fallback(self):
        with tempfile.TemporaryDirectory() as tmp:
            missing = Path(tmp) / "missing_pure_core.dll"
            with patch.dict(os.environ, {"NARWHAL_PURE_CORE": str(missing)}):
                native_solid_constraints._reset_for_tests()
                with self.assertRaises(native_solid_constraints.NativeSolidConstraintsError):
                    native_solid_constraints.move_edge_constrain(
                        "FirstFaceNormal", (1.0, 0.0, 0.0), [(1.0, 0.0, 0.0), (0.0, 1.0, 0.0)]
                    )
                with self.assertRaises(native_solid_constraints.NativeSolidConstraintsError):
                    native_solid_constraints.move_face_to_boundary(
                        (0.0, 0.0, 0.0), (0.0, 0.0, 1.0),
                        (0.0, 0.0, 5.0), (0.0, 0.0, 1.0),
                    )

        with patch.dict(os.environ, {"NARWHAL_PURE_CORE": ""}):
            native_solid_constraints._reset_for_tests()
            with self.assertRaises(native_solid_constraints.NativeSolidConstraintsError):
                native_solid_constraints.move_edge_constrain(
                    "FirstFaceNormal", (1.0, 0.0, 0.0), [(1.0, 0.0, 0.0), (0.0, 1.0, 0.0)]
                )

        class BadAbi:
            @staticmethod
            def narwhal_pure_core_abi_version():
                return 99

            @staticmethod
            def narwhal_pure_core_solid_constraints_abi():
                return 1

        with patch.object(native_solid_constraints, "_cache", None), \
                patch.object(native_solid_constraints.ctypes, "CDLL", return_value=BadAbi()):
            with self.assertRaises(native_solid_constraints.NativeSolidConstraintsError):
                native_solid_constraints.move_face_to_boundary(
                    (0.0, 0.0, 0.0), (0.0, 0.0, 1.0),
                    (0.0, 0.0, 5.0), (0.0, 0.0, 1.0),
                )


class SolidCommandFlowTests(unittest.TestCase):
    """Exercise the real MoveFaceCmd / MoveEdgeCmd state machine and native DLL."""

    @staticmethod
    def _load_mock_solid_commands():
        # Always install isolated local stubs for the command-framework modules
        # that solid_commands imports so MoveFaceCmd and MoveEdgeCmd execute
        # directly against the real Rust DLL on every host (Windows and Linux CI).
        pkg_attrs = (
            "cplane", "options", "commands", "bridge",
            "curve_inputs", "kernel", "solid_commands",
        )
        saved_modules = {k: sys.modules.get(k) for k in (
            "rhino3dm", *(f"narwhal3d.{a}" for a in pkg_attrs)
        )}
        _sentinel = object()
        pkg_obj = sys.modules["narwhal3d"]
        saved_pkg_attrs = {a: getattr(pkg_obj, a, _sentinel) for a in pkg_attrs}

        def _cleanup():
            for k, v in saved_modules.items():
                if v is None:
                    sys.modules.pop(k, None)
                else:
                    sys.modules[k] = v
            for a, v in saved_pkg_attrs.items():
                if v is _sentinel:
                    if hasattr(pkg_obj, a):
                        delattr(pkg_obj, a)
                else:
                    setattr(pkg_obj, a, v)

        try:
            sys.modules.pop("narwhal3d.solid_commands", None)
            if hasattr(pkg_obj, "solid_commands"):
                delattr(pkg_obj, "solid_commands")

            class _MockBrep:
                pass

            class _MockExtrusion:
                pass

            r3_stub = types.ModuleType("rhino3dm")
            r3_stub.Brep = _MockBrep
            r3_stub.Extrusion = _MockExtrusion
            sys.modules["rhino3dm"] = r3_stub

            cplane_mod = _load_pkg_module("cplane", "narwhal3d/cplane.py")
            options = _load_pkg_module("options", "narwhal3d/options.py")
            pkg_obj.cplane = cplane_mod
            pkg_obj.options = options

            class _StubCommand:
                name = ""
                description = ""
                steps = []
                variable_points = False
                options = ()
                preselect_names = 0
                accepts_subobjects = False
                records_undo = True

                def __init__(self):
                    self.args = []
                    self.step_index = 0
                    self.steps = list(type(self).steps)
                    self.opt = options.defaults(self.options)
                    self.pending_option = None
                    self.mode = None

                @property
                def prompt(self):
                    if self.pending_option is not None:
                        return options.value_prompt(self.pending_option)
                    base = self.steps[self.step_index][0] if self.step_index < len(self.steps) else ""
                    return options.format_prompt(base, self.options, self.opt)

                def _active_cplane(self, ctx):
                    return sys.modules["narwhal3d.cplane"].WORLD_TOP

                def _last_point(self):
                    for v in reversed(self.args):
                        if isinstance(v, tuple) and len(v) == 3:
                            return v
                    return None

                def _parse(self, kind, text, ctx=None):
                    if kind == "point":
                        parts = [float(p.strip()) for p in text.split(",")]
                        if len(parts) != 3:
                            raise ValueError(f"bad point {text!r}")
                        return tuple(parts)
                    return text.strip()

                def on_mode(self, name, ctx):
                    return f"{self.name}: the {name} option is not implemented yet", False

                def on_option_set(self, option, value, ctx):
                    return None

                def _recorded(self, ctx, work):
                    begin = getattr(ctx, "begin_undo", None)
                    if callable(begin):
                        begin(self.name)
                    try:
                        return work()
                    finally:
                        end = getattr(ctx, "end_undo", None)
                        if callable(end):
                            end()

                def begin(self, ctx):
                    sel = list(ctx.selected_objects()) if hasattr(ctx, "selected_objects") else []
                    if self.preselect_names and sel and self.steps and self.steps[0][1] == "objects":
                        self.args.append(sel[0].name)
                        self.step_index += 1
                    return None, False

                def feed(self, text, ctx):
                    return self._recorded(ctx, lambda: self._feed(text, ctx))

                def _feed(self, text, ctx):
                    text = (text or "").strip()
                    if self.pending_option is not None:
                        opt = self.pending_option
                        if not text:
                            self.pending_option = None
                            return f"{opt.name} unchanged", False
                        val, err = options.coerce(opt, text)
                        if err:
                            return err, False
                        self.opt[opt.name] = val
                        self.pending_option = None
                        hook = self.on_option_set(opt, val, ctx)
                        return hook if hook is not None else (options.format_option(opt, self.opt), False)
                    if self.options and text:
                        m = options.match(text, self.options, self.opt)
                        if m.status == options.SET:
                            self.opt[m.option.name] = m.value
                            hook = self.on_option_set(m.option, m.value, ctx)
                            return hook if hook is not None else (options.format_option(m.option, self.opt), False)
                        if m.status == options.NEEDS_VALUE:
                            self.pending_option = m.option
                            return None, False
                        if m.status == options.BRANCH:
                            self.mode = m.option.name
                            return self.on_mode(m.option.name, ctx)
                        if m.status != options.NONE:
                            return m.message, False
                    if self.step_index < len(self.steps) and self.steps[self.step_index][1] == "objects":
                        if not text:
                            sel = list(ctx.selected_objects())
                            if not sel:
                                return "Nothing selected", False
                            text = sel[0].name
                        self.args.append(text)
                        self.step_index += 1
                        return (self.execute(ctx) if self.step_index >= len(self.steps) else (None, False))
                    if not text:
                        return f"{self.name} cancelled", True
                    val = self._parse(self.steps[self.step_index][1], text, ctx)
                    self.args.append(val)
                    self.step_index += 1
                    return (self.execute(ctx) if self.step_index >= len(self.steps) else (None, False))

            class _HeightMixin:
                pass

            commands_stub = types.ModuleType("narwhal3d.commands")
            commands_stub.OBJECTS = "objects"
            commands_stub.OBJECTS_MULTI = "objects_multi"
            commands_stub.POINT = "point"
            commands_stub.DISTANCE = "distance"
            commands_stub.Command = _StubCommand
            commands_stub.HeightAxisMixin = _HeightMixin
            commands_stub.COMMANDS = {}
            commands_stub._num = lambda v: f"{float(v):g}"
            commands_stub._document_tolerance = lambda ctx: 0.01
            sys.modules["narwhal3d.commands"] = commands_stub
            pkg_obj.commands = commands_stub

            bridge_stub = types.ModuleType("narwhal3d.bridge")
            sys.modules["narwhal3d.bridge"] = bridge_stub
            pkg_obj.bridge = bridge_stub

            ci_stub = types.ModuleType("narwhal3d.curve_inputs")
            ci_stub.PickSequence = lambda: None
            sys.modules["narwhal3d.curve_inputs"] = ci_stub
            pkg_obj.curve_inputs = ci_stub

            kernel_stub = types.ModuleType("narwhal3d.kernel")

            class _StubKernelError(RuntimeError):
                pass

            kernel_stub.KernelError = _StubKernelError
            sys.modules["narwhal3d.kernel"] = kernel_stub
            pkg_obj.kernel = kernel_stub

            sc = _load_pkg_module("solid_commands", "narwhal3d/solid_commands.py")
            pkg_obj.solid_commands = sc
            sc._test_cleanup = _cleanup
            return sc
        except Exception:
            _cleanup()
            raise

    def test_mock_command_flow_and_refusals(self):
        sc = self._load_mock_solid_commands()
        self.addCleanup(sc._test_cleanup)
        try:
            r3_mod = sys.modules["rhino3dm"]
            bridge_mod = sc.bridge
            moves = []
            undo_log = []

            class MockFace:
                def __init__(self, plane, *, covers=True, cover_error=None):
                    self.plane = plane
                    self.covers = covers
                    self.cover_error = cover_error

            class MockGeom(r3_mod.Brep):
                def __init__(self, shape_tag, faces, edges=None, adjacent=None, adjacent_ids=None):
                    self.shape_tag = shape_tag
                    self.faces = faces
                    self.edges = edges or []
                    self.adjacent = adjacent or {}
                    self.adjacent_ids = adjacent_ids or {}

            class MockOcct:
                @staticmethod
                def unique_faces(shape):
                    return shape.faces

                @staticmethod
                def _unique_edges(shape):
                    return shape.edges

                @staticmethod
                def face_plane(face):
                    return face.plane if face is not None else None

                @staticmethod
                def surface_centroid(face):
                    return face.plane[0]

                @staticmethod
                def face_covers_translated_face(face, bface, vec):
                    err = getattr(bface, "cover_error", None)
                    if err is not None:
                        raise err
                    return bool(getattr(bface, "covers", True))

                @staticmethod
                def edge_adjacent_face_planes(shape, edge_idx):
                    return shape.adjacent[edge_idx]

                @staticmethod
                def edge_adjacent_face_indices(shape, edge_idx):
                    return shape.adjacent_ids.get(edge_idx, [1, 2])

            box = MockGeom(
                "box",
                faces=[
                    MockFace(((2.0, 2.0, 3.0), (1.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, 1.0))),
                    MockFace(((2.0, 0.0, 1.5), (1.0, 0.0, 0.0), (0.0, 0.0, 1.0), (0.0, -1.0, 0.0))),
                ],
                edges=["e1", "e2", "e3"],
                adjacent={
                    1: [
                        ((2.0, 0.0, 1.5), (1.0, 0.0, 0.0), (0.0, 0.0, 1.0), (0.0, -1.0, 0.0)),
                        ((2.0, 2.0, 3.0), (1.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, 1.0)),
                    ],
                    2: [((0.0, 0.0, 0.0), (1.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, 1.0))],
                    3: [
                        ((0.0, 0.0, 0.0), (1.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, 1.0)),
                        ((0.0, 0.0, 0.0), (1.0, 0.0, 0.0), (0.0, -1.0, 0.0), (0.0, 0.0, -1.0)),
                    ],
                },
                adjacent_ids={1: [2, 6], 2: [1], 3: [1, 3]},
            )
            wall = MockGeom(
                "wall",
                faces=[MockFace(((2.0, 2.0, 8.0), (1.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, 1.0)))],
            )
            tilt_rad = math.radians(30.0)
            tilted_wall = MockGeom(
                "tilted",
                faces=[MockFace(
                    ((2.0, 2.0, 6.0), (1.0, 0.0, 0.0),
                     (0.0, math.cos(tilt_rad), math.sin(tilt_rad)),
                     (0.0, -math.sin(tilt_rad), math.cos(tilt_rad))),
                )],
            )
            distant_wall = MockGeom(
                "distant",
                faces=[MockFace(
                    ((102.0, 102.0, 8.0), (1.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, 1.0)),
                    covers=False,
                )],
            )
            side_wall = MockGeom(
                "side",
                faces=[MockFace(((8.0, 2.0, 1.5), (0.0, 1.0, 0.0), (0.0, 0.0, 1.0), (1.0, 0.0, 0.0)))],
            )
            curved_wall = MockGeom("curved", faces=[MockFace(None)])
            multi_wall = MockGeom(
                "multi",
                faces=[
                    MockFace(((2.0, 2.0, 0.0), (1.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, -1.0))),
                    MockFace(((2.0, 2.0, 7.5), (1.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, 1.0))),
                ],
            )

            bridge_mod._occt = lambda: MockOcct
            bridge_mod._occt_operand = lambda g: g
            bridge_mod.planar_face_shape = lambda g: g.faces[0] if len(g.faces) == 1 else None
            bridge_mod.faces_at_points = lambda g, pts: [2 if pts[0][2] > 5.0 else 1]
            bridge_mod.rebuild_object_mesh = lambda name, geom: False

            def fake_move_subobject(geom, kind, sub_id, vec):
                moves.append((kind, sub_id, vec))
                return MockGeom("moved", geom.faces, geom.edges, geom.adjacent, geom.adjacent_ids)

            bridge_mod.move_subobject = fake_move_subobject
            sc._edge_at = lambda shape, pt, tol: (1 if abs(pt[1]) < 0.5 else 2 if pt[0] < 1.0 else 3)

            class MockModel:
                def __init__(self, objs):
                    self.objs = dict(objs)

                def object_id_by_name(self, name):
                    return name if name in self.objs else None

                def replace_geometry(self, oid, geom):
                    self.objs[oid] = geom

                def remove_object(self, oid):
                    return self.objs.pop(oid, None) is not None

            class MockCtx:
                def __init__(self, objs, sel=(), sub_sel=()):
                    self.model = MockModel(objs)
                    self.sel = list(sel)
                    self.sub_sel = list(sub_sel)
                    self.changes = []

                def geom_by_name(self, name):
                    return self.model.objs.get(name)

                def selected_objects(self):
                    return [types.SimpleNamespace(name=n) for n in self.sel]

                def selected_subobjects(self):
                    return list(self.sub_sel)

                def clear_subobject_selection(self):
                    self.sub_sel = []

                def begin_undo(self, name):
                    undo_log.append(("begin", name))

                def end_undo(self):
                    undo_log.append(("end", None))

                def note_change(self, name):
                    self.changes.append(name)

            # 1. MoveEdge FirstFaceNormal, SecondFaceNormal, AverageFacesNormal
            #    (0,-1,0) & (0,0,1) with (0, 1, 2) -> (0, 1, 0), (0, 0, 2), (0, -0.5, 0.5)
            for mode_name, expected_vec in (
                ("FirstFaceNormal", (0.0, 1.0, 0.0)),
                ("SecondFaceNormal", (0.0, 0.0, 2.0)),
                ("AverageFacesNormal", (0.0, -0.5, 0.5)),
            ):
                ctx = MockCtx({"B": box}, sel=["B"])
                cmd = sc.MoveEdgeCmd()
                cmd.begin(ctx)
                self.assertEqual(cmd.opt.get("DirectionConstraint"), "None")
                opt_msg, opt_done = cmd.feed(f"DirectionConstraint={mode_name}", ctx)
                self.assertFalse(opt_done)
                self.assertIn("ascending face index", opt_msg)
                cmd.feed("2,0,3", ctx)
                # Prompt echoes which face is "first" (ascending face index) once edge is picked.
                self.assertIn("first=face 2", cmd.prompt)
                cmd.feed("2,0,3", ctx)
                msg, done = cmd.feed("2,1,5", ctx)
                self.assertTrue(done)
                self.assertIn("Moved edge 1 of B", msg)
                self.assertEqual(ctx.changes, ["MoveEdge"])
                self.assertEqual(moves[-1][0], "edge")
                for a, b in zip(moves[-1][2], expected_vec):
                    self.assertAlmostEqual(a, b, delta=1e-12)

            # 2. MoveEdge SecondFaceNormal with 1-face edge refused cleanly without mutation
            ctx2 = MockCtx({"B": box}, sel=["B"])
            cmd2 = sc.MoveEdgeCmd()
            cmd2.begin(ctx2)
            cmd2.feed("DirectionConstraint=SecondFaceNormal", ctx2)
            cmd2.feed("0,2,3", ctx2)
            cmd2.feed("0,2,3", ctx2)
            msg2, done2 = cmd2.feed("0,3,5", ctx2)
            self.assertTrue(done2)
            self.assertIn("fewer than 2 adjacent faces", msg2)
            self.assertEqual(ctx2.changes, [])

            # 3. MoveEdge AverageFacesNormal with opposing normals refused cleanly
            ctx3 = MockCtx({"B": box}, sel=["B"])
            cmd3 = sc.MoveEdgeCmd()
            cmd3.begin(ctx3)
            cmd3.feed("DirectionConstraint=AverageFacesNormal", ctx3)
            cmd3.feed("3,2,3", ctx3)
            cmd3.feed("3,2,3", ctx3)
            msg3, done3 = cmd3.feed("3,3,5", ctx3)
            self.assertTrue(done3)
            self.assertIn("cancel or are degenerate", msg3)
            self.assertEqual(ctx3.changes, [])

            # 4. MoveFace ToBoundary to single-face planar surface at z=8 (DeleteBoundary=No default)
            ctx4 = MockCtx({"B": box, "Wall": wall}, sel=["B"])
            cmd4 = sc.MoveFaceCmd()
            cmd4.begin(ctx4)
            self.assertEqual(cmd4.opt.get("DirectionConstraint"), "None")
            self.assertFalse(cmd4.opt.get("DeleteBoundary"))
            cmd4.feed("DirectionConstraint=Normal", ctx4)
            cmd4.feed("2,2,3", ctx4)
            cmd4.feed("ToBoundary", ctx4)
            self.assertEqual(cmd4.preview_wires(ctx4.geom_by_name, (2, 2, 5)), [])
            msg4, done4 = cmd4.feed("Wall", ctx4)
            self.assertTrue(done4)
            self.assertIn("Moved face 1 of B", msg4)
            self.assertEqual(ctx4.changes, ["MoveFace"])
            self.assertIn("Wall", ctx4.model.objs)
            self.assertEqual(moves[-1], ("face", 1, (0.0, 0.0, 5.0)))

            # 4a. MoveFace ToBoundary with DeleteBoundary=Yes deletes boundary in the same single Undo step
            ctx4a = MockCtx({"B": box, "Wall": wall}, sel=["B"])
            cmd4a = sc.MoveFaceCmd()
            cmd4a.begin(ctx4a)
            cmd4a.feed("DeleteBoundary=Yes", ctx4a)
            self.assertTrue(cmd4a.opt.get("DeleteBoundary"))
            cmd4a.feed("2,2,3", ctx4a)
            cmd4a.feed("ToBoundary", ctx4a)
            undo_del_before = len(undo_log)
            msg4a, done4a = cmd4a.feed("Wall", ctx4a)
            self.assertTrue(done4a)
            self.assertIn("Moved face 1 of B", msg4a)
            self.assertIn("deleted boundary Wall", msg4a)
            self.assertEqual(ctx4a.changes, ["MoveFace"])
            self.assertNotIn("Wall", ctx4a.model.objs)
            self.assertIn("B", ctx4a.model.objs)
            self.assertEqual(undo_log[undo_del_before:], [("begin", "MoveFace"), ("end", None)])

            # 4b. MoveFace ToBoundary chosen BEFORE selecting solid and face
            ctx4b = MockCtx({"B": box, "Wall": wall})
            cmd4b = sc.MoveFaceCmd()
            cmd4b.begin(ctx4b)
            cmd4b.feed("ToBoundary", ctx4b)
            cmd4b.feed("B", ctx4b)
            cmd4b.feed("2,2,3", ctx4b)
            msg4b, done4b = cmd4b.feed("Wall", ctx4b)
            self.assertTrue(done4b)
            self.assertIn("Moved face 1 of B", msg4b)
            self.assertEqual(moves[-1], ("face", 1, (0.0, 0.0, 5.0)))

            # 4c. MoveFace ToBoundary via subobject face selection at boundary prompt
            ctx4c = MockCtx({"B": box, "Multi": multi_wall}, sel=["B"])
            cmd4c = sc.MoveFaceCmd()
            cmd4c.begin(ctx4c)
            cmd4c.pick_face("B", 1, None, ctx4c)
            cmd4c.feed("ToBoundary", ctx4c)
            ctx4c.sub_sel = [("Multi", "Face", 2)]
            msg4c, done4c = cmd4c.feed("", ctx4c)
            self.assertTrue(done4c)
            self.assertIn("Moved face 1 of B", msg4c)
            self.assertEqual(moves[-1], ("face", 1, (0.0, 0.0, 4.5)))

            # 4d. MoveFace ToBoundary to multi-face solid via typed point
            ctx4d = MockCtx({"B": box, "Multi": multi_wall}, sel=["B"])
            cmd4d = sc.MoveFaceCmd()
            cmd4d.begin(ctx4d)
            cmd4d.feed("2,2,3", ctx4d)
            cmd4d.feed("ToBoundary", ctx4d)
            cmd4d.feed("Multi", ctx4d)
            msg4d, done4d = cmd4d.feed("2,2,7.5", ctx4d)
            self.assertTrue(done4d)
            self.assertIn("Moved face 1 of B", msg4d)
            self.assertEqual(moves[-1], ("face", 1, (0.0, 0.0, 4.5)))

            # 5. MoveFace ToBoundary to multi-face solid via pick_face (single Undo boundary)
            ctx5 = MockCtx({"B": box, "Multi": multi_wall}, sel=["B"])
            cmd5 = sc.MoveFaceCmd()
            cmd5.begin(ctx5)
            cmd5.pick_face("B", 1, None, ctx5)
            cmd5.feed("ToBoundary", ctx5)
            cmd5.feed("Multi", ctx5)
            self.assertEqual(cmd5.step_index, 3)
            self.assertEqual(cmd5.preview_wires(ctx5.geom_by_name, (2, 2, 9)), [])
            undo_before = len(undo_log)
            msg5, done5 = cmd5.pick_face("Multi", 2, None, ctx5)
            self.assertTrue(done5)
            self.assertIn("Moved face 1 of B", msg5)
            self.assertEqual(moves[-1], ("face", 1, (0.0, 0.0, 4.5)))
            self.assertEqual(undo_log[undo_before:], [("begin", "MoveFace"), ("end", None)])

            # 6. MoveFace ToBoundary refusals: tilted, non-covering, OCCT failure, parallel, curved, coplanar, missing
            coplanar_wall = MockGeom(
                "coplanar",
                faces=[MockFace(((2.0, 2.0, 3.0), (1.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, 1.0)))],
            )
            kernel_err_wall = MockGeom(
                "kernel_err",
                faces=[MockFace(
                    ((2.0, 2.0, 8.0), (1.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, 1.0)),
                    cover_error=sys.modules["narwhal3d.kernel"].KernelError(
                        "MoveFace ToBoundary: OCCT common-area coverage check failed "
                        "(BRepAlgoAPI_Common did not complete)"
                    ),
                )],
            )
            for target_name, expect_sub in (
                ("Tilted", "tilted"),
                ("Tilted", "not implemented yet"),
                ("Distant", "does not reach"),
                ("KernelErr", "BRepAlgoAPI_Common did not complete"),
                ("Side", "parallel"),
                ("Curved", "planar"),
                ("Coplanar", "already lies on the boundary"),
                ("MissingObj", "no object named"),
            ):
                ctx_bad = MockCtx(
                    {
                        "B": box,
                        "Tilted": tilted_wall,
                        "Distant": distant_wall,
                        "KernelErr": kernel_err_wall,
                        "Side": side_wall,
                        "Curved": curved_wall,
                        "Coplanar": coplanar_wall,
                    },
                    sel=["B"],
                )
                c_bad = sc.MoveFaceCmd()
                c_bad.begin(ctx_bad)
                c_bad.feed("DeleteBoundary=Yes", ctx_bad)
                c_bad.pick_face("B", 1, None, ctx_bad)
                c_bad.feed("ToBoundary", ctx_bad)
                m_bad, d_bad = c_bad.feed(target_name, ctx_bad)
                self.assertTrue(d_bad)
                self.assertIn(expect_sub, m_bad)
                self.assertEqual(ctx_bad.changes, [])
                if target_name in ctx_bad.model.objs:
                    self.assertIn(target_name, ctx_bad.model.objs)
        finally:
            sc._test_cleanup()


class RealOcctSolidConstraintsTests(unittest.TestCase):
    """Exact OCCT + NarwhalModel + Undo/Redo + recipe checks (skipped when OCP/rhino3dm absent)."""

    def test_move_edge_constraints_and_move_face_to_boundary_exact_geometry(self):
        if not _HAVE_RHINO3DM:
            self.skipTest("rhino3dm not installed on this host")
        _load_pkg_module("cplane", "narwhal3d/cplane.py")
        bridge = _load_pkg_module("bridge", "narwhal3d/bridge.py")
        model_mod = _load_pkg_module("model", "narwhal3d/model.py")
        _load_pkg_module("options", "narwhal3d/options.py")
        commands = _load_pkg_module("commands", "narwhal3d/commands.py")
        _load_pkg_module("solid_commands", "narwhal3d/solid_commands.py")
        from narwhal3d import kernel  # noqa: E402
        from narwhal3d.kernel import occt_backend as ob  # noqa: E402

        if not ob.available():
            self.skipTest(f"OCCT unavailable: {ob.unavailable_reason()}")

        class RealCtx(commands.NarwhalContext):
            def __init__(self):
                super().__init__(model_mod.NarwhalModel())
                self.selection = []
                self.subobjects = []

            def add(self, geom, name):
                self.model.add_object(geom, name, 0)

            def geom_by_name(self, name):
                for o in self.model.file.Objects:
                    if o.Attributes.Name == name:
                        return o.Geometry
                return None

            def object_by_name(self, name):
                return None

            def selected_objects(self):
                return [types.SimpleNamespace(name=n) for n in self.selection]

            def select_by_names(self, names):
                self.selection = list(names)

            def selected_subobjects(self):
                return list(self.subobjects)

            def clear_subobject_selection(self):
                self.subobjects = []

            def rebuild_display(self):
                pass

            def active_cplane(self):
                return sys.modules["narwhal3d.cplane"].WORLD_TOP

        def drive(cmd_key, inputs, ctx, select=()):
            ctx.select_by_names(select)
            cmd = type(commands.COMMANDS[cmd_key])()
            msg, done = cmd.begin(ctx)
            for item in inputs:
                if done:
                    break
                msg, done = cmd.feed(item, ctx)
            return cmd, msg, done

        # --- MoveEdge FirstFaceNormal, SecondFaceNormal, AverageFacesNormal + Undo + Recipe ---
        for mode_name in ("FirstFaceNormal", "SecondFaceNormal", "AverageFacesNormal"):
            with self.subTest(move_edge_mode=mode_name):
                ctx = RealCtx()
                ctx.add(bridge.make_box((0, 0, 0), (4, 4, 0), 3), "B")
                box_before = ctx.geom_by_name("B")
                shape_before = bridge._occt_operand(box_before)
                self.assertIsNotNone(shape_before)
                sc_mod = sys.modules["narwhal3d.solid_commands"]
                eid = sc_mod._edge_at(shape_before, (2, 0, 3), 0.01)
                planes = ob.edge_adjacent_face_planes(shape_before, eid)
                expected_vec = _oracle_edge_constrain(
                    mode_name, (0.0, 1.0, 2.0), [p[3] if p else None for p in planes]
                )
                verts_before = [ob._local_point(v) for v in ob._unique_vertices(shape_before)]
                moved_endpoints = ((0.0, 0.0, 3.0), (4.0, 0.0, 3.0))
                expected_verts = sorted(
                    tuple(p[i] + expected_vec[i] for i in range(3))
                    if any(math.dist(p, ep) <= 1e-9 for ep in moved_endpoints) else p
                    for p in verts_before
                )

                undo_depth_before = len(ctx.undo._undo)
                _cmd, msg, done = drive(
                    "moveedge",
                    [f"DirectionConstraint={mode_name}", "2,0,3", "2,0,3", "2,1,5"],
                    ctx,
                    select=["B"],
                )
                self.assertTrue(done, msg)
                self.assertIn("Moved edge", msg)
                self.assertEqual(len(ctx.undo._undo), undo_depth_before + 1)

                # Verify reported displacement matches the constraint oracle.
                msg_vec = tuple(float(c) for c in msg.split(" by ", 1)[1].split(","))
                self.assertEqual(len(msg_vec), 3)
                for a, b in zip(msg_vec, expected_vec):
                    self.assertAlmostEqual(a, b, delta=1e-9)

                moved = ctx.geom_by_name("B")
                self.assertTrue(moved.IsSolid)
                master = bridge._occt_operand(moved)
                self.assertIsNotNone(master)
                self.assertTrue(ob.is_airtight(master))
                verts_after = sorted(ob._local_point(v) for v in ob._unique_vertices(master))
                self.assertEqual(len(verts_after), len(expected_verts))
                for actual_pt, exp_pt in zip(verts_after, expected_verts):
                    for a, b in zip(actual_pt, exp_pt):
                        self.assertAlmostEqual(a, b, delta=1e-7)

                rec = kernel.recipe_of(moved)
                rebuilt = ob.from_recipe(rec)
                self.assertTrue(ob.is_airtight(rebuilt))
                verts_rebuilt = sorted(ob._local_point(v) for v in ob._unique_vertices(rebuilt))
                self.assertEqual(len(verts_rebuilt), len(expected_verts))
                for actual_pt, exp_pt in zip(verts_rebuilt, expected_verts):
                    for a, b in zip(actual_pt, exp_pt):
                        self.assertAlmostEqual(a, b, delta=1e-7)

                # Undo restores original box in one step.
                self.assertEqual(ctx.undo_last(), "MoveEdge")
                restored = ctx.geom_by_name("B")
                _, hi_restored = ob.tight_bbox(bridge._occt_operand(restored))
                self.assertAlmostEqual(hi_restored[2], 3.0, delta=1e-9)

        # --- MoveEdge refusals on cylinder edge (curved wall face) ---
        # Pick (-2, 0, 4) on the top circular rim away from the seam vertex at (2, 0, 4).
        ctx_cyl = RealCtx()
        ctx_cyl.add(bridge.make_cylinder((0, 0, 0), 2.0, 4.0), "Cyl")
        _cmd, msg, done = drive(
            "moveedge",
            ["DirectionConstraint=AverageFacesNormal", "-2,0,4", "-2,0,4", "-2,0,6"],
            ctx_cyl,
            select=["Cyl"],
        )
        self.assertTrue(done, msg)
        self.assertIn("curved adjacent face", msg)
        _, hi_cyl = ob.tight_bbox(bridge._occt_operand(ctx_cyl.geom_by_name("Cyl")))
        self.assertAlmostEqual(hi_cyl[2], 4.0, delta=1e-9)

        # --- MoveFace ToBoundary (parallel covering boundary, DeleteBoundary=No & Yes, Undo) ---
        ctx_f = RealCtx()
        ctx_f.add(bridge.make_box((0, 0, 0), (4, 4, 0), 3), "B")
        wall_rect = bridge.make_rectangle((-1, -1, 8), (5, 5, 8))
        wall = bridge.make_planar_srf([wall_rect])[0]
        ctx_f.add(wall, "Wall")
        undo_before = len(ctx_f.undo._undo)
        _cmd, msg, done = drive("moveface", ["2,2,3", "ToBoundary", "Wall"], ctx_f, select=["B"])
        self.assertTrue(done, msg)
        self.assertIn("Moved face", msg)
        self.assertEqual(len(ctx_f.undo._undo), undo_before + 1)
        self.assertIsNotNone(ctx_f.geom_by_name("Wall"))  # DeleteBoundary=No default preserves Wall
        moved_b = ctx_f.geom_by_name("B")
        self.assertTrue(moved_b.IsSolid)
        m_master = bridge._occt_operand(moved_b)
        self.assertIsNotNone(m_master)
        self.assertTrue(ob.is_airtight(m_master))
        lo, hi = ob.tight_bbox(m_master)
        self.assertAlmostEqual(lo[2], 0.0, delta=1e-9)
        self.assertAlmostEqual(hi[2], 8.0, delta=1e-9)
        rebuilt = ob.from_recipe(kernel.recipe_of(moved_b))
        self.assertAlmostEqual(ob.tight_bbox(rebuilt)[1][2], 8.0, delta=1e-9)

        # Undo reverts MoveFace ToBoundary in one step.
        self.assertEqual(ctx_f.undo_last(), "MoveFace")
        _, hi_back = ob.tight_bbox(bridge._occt_operand(ctx_f.geom_by_name("B")))
        self.assertAlmostEqual(hi_back[2], 3.0, delta=1e-9)

        # DeleteBoundary=Yes deletes Wall in the same single Undo step; Undo restores both.
        undo_del_before = len(ctx_f.undo._undo)
        _cmd, msg_del, done_del = drive(
            "moveface", ["DeleteBoundary=Yes", "2,2,3", "ToBoundary", "Wall"], ctx_f, select=["B"]
        )
        self.assertTrue(done_del, msg_del)
        self.assertIn("Moved face", msg_del)
        self.assertEqual(len(ctx_f.undo._undo), undo_del_before + 1)
        self.assertIsNone(ctx_f.geom_by_name("Wall"))
        _, hi_del = ob.tight_bbox(bridge._occt_operand(ctx_f.geom_by_name("B")))
        self.assertAlmostEqual(hi_del[2], 8.0, delta=1e-9)
        self.assertEqual(ctx_f.undo_last(), "MoveFace")
        self.assertIsNotNone(ctx_f.geom_by_name("Wall"))
        _, hi_del_back = ob.tight_bbox(bridge._occt_operand(ctx_f.geom_by_name("B")))
        self.assertAlmostEqual(hi_del_back[2], 3.0, delta=1e-9)

        # Inward ToBoundary (8 -> 5 via multi-face box top face covering Tall footprint)
        ctx_in = RealCtx()
        ctx_in.add(bridge.make_box((0, 0, 0), (4, 4, 0), 8), "Tall")
        ctx_in.add(bridge.make_box((-1, -1, 0), (5, 5, 0), 5), "Ref")
        _cmd, msg, done = drive("moveface", ["2,2,8", "ToBoundary", "Ref", "2,2,5"], ctx_in, select=["Tall"])
        self.assertTrue(done, msg)
        self.assertIn("Moved face", msg)
        _, hi_in = ob.tight_bbox(bridge._occt_operand(ctx_in.geom_by_name("Tall")))
        self.assertAlmostEqual(hi_in[2], 5.0, delta=1e-9)

        # Refusal: 30-degree tilted boundary plane through (2, 2, 6) -- refused by name, solid untouched.
        ctx_tilt = RealCtx()
        ctx_tilt.add(bridge.make_box((0, 0, 0), (4, 4, 0), 3), "B")
        tan30 = math.tan(math.radians(30.0))
        z_lo = 6.0 + (-1.0 - 2.0) * tan30
        z_hi = 6.0 + (5.0 - 2.0) * tan30
        tilt_curve = bridge.make_polyline(
            [(-1.0, -1.0, z_lo), (5.0, -1.0, z_lo), (5.0, 5.0, z_hi), (-1.0, 5.0, z_hi)],
            degree=1,
            closed=True,
        )
        ctx_tilt.add(bridge.make_planar_srf([tilt_curve])[0], "Tilted")
        _cmd, msg_tilt, done_tilt = drive(
            "moveface", ["DeleteBoundary=Yes", "2,2,3", "ToBoundary", "Tilted"], ctx_tilt, select=["B"]
        )
        self.assertTrue(done_tilt, msg_tilt)
        self.assertIn("tilted", msg_tilt)
        self.assertIn("not implemented yet", msg_tilt)
        self.assertIsNotNone(ctx_tilt.geom_by_name("Tilted"))
        _, hi_tilt = ob.tight_bbox(bridge._occt_operand(ctx_tilt.geom_by_name("B")))
        self.assertAlmostEqual(hi_tilt[2], 3.0, delta=1e-9)

        # Refusals: exact trimmed-boundary face coverage (AABB encloses [0,4]x[0,4], but face is not covered).
        # 1. Triangle (-1,-1), (5,-1), (-1,5) at z=8: face corner (4,4) lies outside.
        # 2. Diamond (2,-1.5), (5.5,2), (2,5.5), (-1.5,2) at z=8: all 4 face corners lie outside.
        # 3. Holed frame (-1,-1)-(5,5) with hole (-0.5,-0.5)-(4.5,4.5) at z=8: hole removes the whole face.
        # 4. Small interior hole (-1,-1)-(5,5) with hole (1.5,1.5)-(2.5,2.5) at z=8: all 4 face corners lie on frame,
        #    but the interior hole uncovers the center of the 4x4 face.
        # 5. Circular disc radius 2.5 centered at (2, 2, 8): box corners at distance 2*sqrt(2) ~= 2.828 lie outside.
        tri_curve = bridge.make_polyline(
            [(-1.0, -1.0, 8.0), (5.0, -1.0, 8.0), (-1.0, 5.0, 8.0)],
            degree=1,
            closed=True,
        )
        diamond_curve = bridge.make_polyline(
            [(2.0, -1.5, 8.0), (5.5, 2.0, 8.0), (2.0, 5.5, 8.0), (-1.5, 2.0, 8.0)],
            degree=1,
            closed=True,
        )
        frame_outer = bridge.make_rectangle((-1.0, -1.0, 8.0), (5.0, 5.0, 8.0))
        frame_hole = bridge.make_rectangle((-0.5, -0.5, 8.0), (4.5, 4.5, 8.0))
        small_hole = bridge.make_rectangle((1.5, 1.5, 8.0), (2.5, 2.5, 8.0))
        small_disc_curve = r3.Circle(r3.Point3d(2.0, 2.0, 8.0), 2.5).ToNurbsCurve()
        for bname, bgeom in (
            ("Triangle", bridge.make_planar_srf([tri_curve])[0]),
            ("Diamond", bridge.make_planar_srf([diamond_curve])[0]),
            ("HoledFrame", bridge.make_planar_srf([frame_outer, frame_hole])[0]),
            ("SmallHoleFrame", bridge.make_planar_srf([frame_outer, small_hole])[0]),
            ("SmallDisc", bridge.make_planar_srf([small_disc_curve])[0]),
        ):
            with self.subTest(exact_coverage_refusal=bname):
                ctx_cov = RealCtx()
                ctx_cov.add(bridge.make_box((0, 0, 0), (4, 4, 0), 3), "B")
                ctx_cov.add(bgeom, bname)
                undo_cov_before = len(ctx_cov.undo._undo)
                _cmd, msg_cov, done_cov = drive(
                    "moveface",
                    ["DeleteBoundary=Yes", "2,2,3", "ToBoundary", bname],
                    ctx_cov,
                    select=["B"],
                )
                self.assertTrue(done_cov, msg_cov)
                self.assertIn("does not reach", msg_cov)
                self.assertEqual(len(ctx_cov.undo._undo), undo_cov_before)
                self.assertIsNotNone(ctx_cov.geom_by_name(bname))
                _, hi_cov = ob.tight_bbox(bridge._occt_operand(ctx_cov.geom_by_name("B")))
                self.assertAlmostEqual(hi_cov[2], 3.0, delta=1e-9)

        # Positive exact curved-boundary coverage: circular disc radius 3.5 centered at (2, 2, 8)
        # covers the entire 4x4 face (corner distance 2*sqrt(2) ~= 2.828 < 3.5) -> moves by (0, 0, 5).
        ctx_disc = RealCtx()
        ctx_disc.add(bridge.make_box((0, 0, 0), (4, 4, 0), 3), "B")
        big_disc_curve = r3.Circle(r3.Point3d(2.0, 2.0, 8.0), 3.5).ToNurbsCurve()
        ctx_disc.add(bridge.make_planar_srf([big_disc_curve])[0], "BigDisc")
        undo_disc_before = len(ctx_disc.undo._undo)
        _cmd, msg_disc, done_disc = drive(
            "moveface", ["2,2,3", "ToBoundary", "BigDisc"], ctx_disc, select=["B"]
        )
        self.assertTrue(done_disc, msg_disc)
        self.assertIn("Moved face", msg_disc)
        self.assertEqual(len(ctx_disc.undo._undo), undo_disc_before + 1)
        disc_vec = tuple(float(c) for c in msg_disc.split(" by ", 1)[1].split(","))
        self.assertEqual(len(disc_vec), 3)
        for a, b in zip(disc_vec, (0.0, 0.0, 5.0)):
            self.assertAlmostEqual(a, b, delta=1e-9)
        moved_disc = ctx_disc.geom_by_name("B")
        self.assertTrue(moved_disc.IsSolid)
        disc_master = bridge._occt_operand(moved_disc)
        self.assertIsNotNone(disc_master)
        self.assertTrue(ob.is_airtight(disc_master))
        lo_disc, hi_disc = ob.tight_bbox(disc_master)
        self.assertAlmostEqual(lo_disc[2], 0.0, delta=1e-9)
        self.assertAlmostEqual(hi_disc[2], 8.0, delta=1e-9)
        rebuilt_disc = ob.from_recipe(kernel.recipe_of(moved_disc))
        self.assertTrue(ob.is_airtight(rebuilt_disc))
        self.assertAlmostEqual(ob.tight_bbox(rebuilt_disc)[1][2], 8.0, delta=1e-9)
        self.assertEqual(ctx_disc.undo_last(), "MoveFace")
        _, hi_disc_back = ob.tight_bbox(bridge._occt_operand(ctx_disc.geom_by_name("B")))
        self.assertAlmostEqual(hi_disc_back[2], 3.0, delta=1e-9)

        # Refusal: distant small planar surface at (100..104, 100..104, 8) -- does not reach, solid untouched.
        ctx_far = RealCtx()
        ctx_far.add(bridge.make_box((0, 0, 0), (4, 4, 0), 3), "B")
        far_rect = bridge.make_rectangle((100, 100, 8), (104, 104, 8))
        ctx_far.add(bridge.make_planar_srf([far_rect])[0], "Far")
        _cmd, msg_far, done_far = drive(
            "moveface", ["DeleteBoundary=Yes", "2,2,3", "ToBoundary", "Far"], ctx_far, select=["B"]
        )
        self.assertTrue(done_far, msg_far)
        self.assertIn("does not reach", msg_far)
        self.assertIsNotNone(ctx_far.geom_by_name("Far"))
        _, hi_far = ob.tight_bbox(bridge._occt_operand(ctx_far.geom_by_name("B")))
        self.assertAlmostEqual(hi_far[2], 3.0, delta=1e-9)

        # Refusal: perpendicular boundary face on Ref (parallel to face normal)
        ctx_par = RealCtx()
        ctx_par.add(bridge.make_box((0, 0, 0), (4, 4, 0), 3), "B")
        ctx_par.add(bridge.make_box((10, 0, 0), (14, 4, 0), 5), "Ref")
        _cmd, msg_par, done_par = drive(
            "moveface", ["2,2,3", "ToBoundary", "Ref", "10,2,2.5"], ctx_par, select=["B"]
        )
        self.assertTrue(done_par)
        self.assertIn("parallel", msg_par)
        _, hi_par = ob.tight_bbox(bridge._occt_operand(ctx_par.geom_by_name("B")))
        self.assertAlmostEqual(hi_par[2], 3.0, delta=1e-9)


    def test_face_coverage_is_exact_on_real_faces(self):
        """Native face coverage on real OCCT faces; expected answers follow from the layout.

        A 2x2 square (or r=1 disk) at z=2 moves up 3 onto the underside of a plate at z=5.
        The 10x10 plate covers it; a 1x1 plate, a plate with an r=0.5 hole under it, or a
        plate the move misses do not.
        """
        from narwhal3d.kernel import occt_backend as ob  # noqa: E402
        from OCP.BRepGProp import BRepGProp
        from OCP.GProp import GProp_GProps

        if not ob.available():
            self.skipTest(f"OCCT unavailable: {ob.unavailable_reason()}")

        def z(face):
            props = GProp_GProps()
            BRepGProp.SurfaceProperties_s(face, props)
            return props.CentreOfMass().Z()

        def at(z0, **recipe):
            return ob.from_recipe({**recipe, "xform": [1, 0, 0, 0, 0, 1, 0, 0,
                                                       0, 0, 1, z0, 0, 0, 0, 1]})

        top = lambda shape: max(ob.unique_faces(shape), key=z)  # noqa: E731
        bottom = lambda shape: min(ob.unique_faces(shape), key=z)  # noqa: E731
        square = top(ob.from_recipe({"kind": "box", "dx": 2, "dy": 2, "dz": 2}))
        disk = top(ob.from_recipe({"kind": "cylinder", "radius": 1, "height": 2}))
        big = bottom(at(5, kind="box", dx=10, dy=10, dz=1))
        tiny = bottom(at(5, kind="box", dx=1, dy=1, dz=1))
        holed = bottom(ob.boolean(at(5, kind="box", dx=10, dy=10, dz=1),
                                  at(4, kind="cylinder", radius=0.5, height=3), "DIFFERENCE"))
        for label, face, boundary, vec, expected in (
                ("square under the big plate", square, big, (0, 0, 3), True),
                ("square under a 1x1 plate", square, tiny, (0, 0, 3), False),
                ("square over the hole", square, holed, (0, 0, 3), False),
                ("square moved off the plate", square, big, (20, 0, 3), False),
                ("disk under the big plate", disk, big, (2, 2, 3), True),
                ("disk over the hole", disk, holed, (0, 0, 3), False),
                ("disk beside the hole", disk, holed, (5, 5, 3), True)):
            with self.subTest(label):
                self.assertIs(ob.face_covers_translated_face(face, boundary, vec), expected)
        with self.assertRaises(ob.KernelError):
            ob.face_covers_translated_face(square, big, (0, 0, float("nan")))


if __name__ == "__main__":
    unittest.main()
