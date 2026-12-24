"""Tween host-boundary and live rhino3dm SDK tests; computational/ABI goldens live in Rust."""
import ctypes
import json
import os
from pathlib import Path
import struct
import sys
import tempfile
import types
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
pkg = types.ModuleType("narwhal3d")
pkg.__path__ = [str(ROOT / "narwhal3d")]
sys.modules["narwhal3d"] = pkg
from narwhal3d import native_tween as native

try:
    import rhino3dm as r3
except ImportError:
    r3 = None
tween = native.tween_curves


def bits(x):
    return struct.pack(">d", float(x)).hex()


def snapshot(c):
    return {
        "degree": c.Degree, "rational": c.IsRational, "closed": c.IsClosed, "valid": c.IsValid,
        "points": [bits(v) for p in c.Points for v in (p.X, p.Y, p.Z, p.W)],
        "knots": [bits(x) for x in c.Knots.ToList()],
        "domain": [bits(c.Domain.T0), bits(c.Domain.T1)],
        "evaluations": [[bits(v) for v in (p.X, p.Y, p.Z)]
                        for p in [c.PointAt(t) for t in (0., .125, .5, .875, 1.)]],
    }


def curve(y=0):
    return r3.NurbsCurve.CreateControlPointCurve([r3.Point3d(i, y, i % 2) for i in range(4)], 3)


class TweenHost(unittest.TestCase):
    def test_admission(self):
        self.assertIs(native.require_support(), True)

    @unittest.skipIf(r3 is None, "rhino3dm unavailable")
    def test_full_sdk_original_captures(self):
        data = json.loads((ROOT / "native/pure_core/tests/fixtures/tween_host23.json").read_text())
        self.assertEqual(len(data["cases"]), 19)
        for case in data["cases"]:
            with self.subTest(case=case["name"]):
                a, b = r3.CommonObject.Decode(case["a"]), r3.CommonObject.Decode(case["b"])
                self.assertTrue(a.IsValid and b.IsValid)
                before = native._native_calls
                out = tween(a, b, case["number"], flip=case["flip"],
                            **(dict(method="SamplePoints", sample_number=case["samples"])
                               if case["samples"] else {}))
                self.assertGreater(native._native_calls, before)
                self.assertEqual([snapshot(c) for c in out], case["expected"])

    @unittest.skipIf(r3 is None, "rhino3dm unavailable")
    def test_small_production_requires_native(self):
        before = native._native_calls
        self.assertEqual(len(tween(curve(), curve(10))), 1)
        self.assertEqual(native._native_calls, before + 1)

    @unittest.skipIf(r3 is None, "rhino3dm unavailable")
    def test_captured_and_sdk_error_contracts(self):
        data = json.loads((ROOT / "native/pure_core/tests/fixtures/tween_host23.json").read_text())
        a, b = curve(), curve(1)
        mismatch = r3.NurbsCurve.CreateControlPointCurve([r3.Point3d(i, 0, 0) for i in range(5)], 3)
        zero = r3.Circle(2).ToNurbsCurve()
        zero.Points[0] = r3.Point4d(0, 0, 0, 0)
        ka = r3.NurbsCurve.CreateControlPointCurve([r3.Point3d(i, i % 3, 0) for i in range(6)], 3)
        kb = ka.Duplicate()
        kb.Knots[3] = kb.Knots[3] + .1
        ops = {
            "number": lambda: tween(a, b, 0),
            "structure": lambda: tween(a, mismatch),
            "sample-number": lambda: tween(a, b, 0, method="SamplePoints", sample_number=4),
            "sample-range": lambda: tween(a, b, 1, method="SamplePoints", sample_number=1),
            "zero-weight": lambda: tween(zero, r3.Circle(2).ToNurbsCurve()),
            "knots": lambda: tween(ka, kb),
        }
        self.assertEqual(len(data["errors"]), 6)
        for expected in data["errors"]:
            with self.subTest(case=expected["name"]):
                with self.assertRaises(ValueError) as caught:
                    ops[expected["name"]]()
                self.assertIs(type(caught.exception), ValueError)
                self.assertEqual(str(caught.exception), expected["message"])
        with self.assertRaisesRegex(ValueError, "SampleNumber must be 2..9999"):
            tween(a, b, 1, method="SamplePoints", sample_number=10000)
        with self.assertRaisesRegex(ValueError, "requires equal degree and control-point structure"):
            tween(a, r3.Circle(2).ToNurbsCurve())

    def test_python_marshalling_shape_refusals(self):
        for first, second in [([], []), ([(0, 0, 1)], [(0, 0, 1)]), ([(0, 0, 0, 1)], [])]:
            with self.assertRaises(ValueError):
                native.interpolate(first, second, 1)

    def test_missing_stale_and_bad_abi(self):
        with tempfile.TemporaryDirectory() as tmp:
            with patch.dict(os.environ, NARWHAL_PURE_CORE=str(Path(tmp) / "missing")):
                with self.assertRaises(RuntimeError):
                    native.require_support()
        with patch.object(native, "_cache", None), patch.object(native.C, "CDLL", return_value=object()):
            with self.assertRaises(RuntimeError):
                native.require_support()
        lib = types.SimpleNamespace(narwhal_pure_core_abi_version=lambda: 999)
        with patch.object(native, "_cache", None), patch.object(native.C, "CDLL", return_value=lib):
            with self.assertRaises(RuntimeError):
                native.require_support()

    def test_protocol_and_nonfinite_faults(self):
        for rc, used in [(0, 0), (0, 5), (-1, 0xffffffffffffffff),
                         (-3, 0xffffffffffffffff), (123, 0xffffffffffffffff), (-11, 4)]:
            def bad(*args, rc=rc, used=used):
                ctypes.cast(args[-1], ctypes.POINTER(ctypes.c_uint64))[0] = used
                return rc
            with self.subTest(rc=rc, used=used), patch.object(native, "_binding", return_value={"plan": bad}):
                with self.assertRaises(RuntimeError):
                    native.interpolate([(0, 0, 0, 1)], [(1, 1, 1, 1)], 1)

        def bad_knots(*args):
            raise ctypes.ArgumentError("invalid knot ABI")
        with patch.object(native, "_binding", return_value={"knots": bad_knots}):
            with self.assertRaises(RuntimeError):
                native.matching_knots([0., 1.], [0., 1.])

        def bad_nan(*args):
            args[-3][0] = float("nan")
            ctypes.cast(args[-1], ctypes.POINTER(ctypes.c_uint64))[0] = 4
            return 0
        with patch.object(native, "_binding", return_value={"plan": bad_nan}):
            with self.assertRaises(RuntimeError):
                native.interpolate([(0, 0, 0, 1)], [(1, 1, 1, 1)], 1)

    @unittest.skipIf(r3 is None, "rhino3dm unavailable")
    def test_no_curve_construction_after_failure(self):
        a, b = curve(), curve(1)
        with patch.object(native, "interpolate", side_effect=RuntimeError("native unavailable")), \
                patch.object(r3, "NurbsCurve", side_effect=AssertionError("must not construct")):
            with self.assertRaisesRegex(RuntimeError, "native unavailable"):
                tween(a, b)
        with patch.object(native, "refit_nurbs", side_effect=RuntimeError("native unavailable")), \
                patch.object(r3, "NurbsCurve", side_effect=AssertionError("must not construct")):
            with self.assertRaisesRegex(RuntimeError, "native unavailable"):
                tween(a, b, 1, method="Refit", sample_number=200, tolerance=0.01)

    @unittest.skipIf(r3 is None, "rhino3dm unavailable")
    def test_refit_incompatible_curves_tolerance_structure_and_monotonicity(self):
        from narwhal3d import native_arclength, nearest
        a = r3.NurbsCurve.CreateControlPointCurve([
            r3.Point3d(0, 0, 0), r3.Point3d(2, 1.5, 0.2), r3.Point3d(4, -1.0, 0.5),
            r3.Point3d(6, 2.0, -0.3), r3.Point3d(8, 0.5, 0.4), r3.Point3d(10, 0, 0)], 3)
        b = r3.NurbsCurve.CreateControlPointCurve([
            r3.Point3d(0, 10, 0), r3.Point3d(1, 12, 1.0), r3.Point3d(2.5, 8.5, -0.5),
            r3.Point3d(4, 11.5, 0.8), r3.Point3d(5.5, 9.0, 0), r3.Point3d(6.5, 13.0, -0.6),
            r3.Point3d(7.5, 9.5, 0.7), r3.Point3d(9, 11.0, 0.2), r3.Point3d(10, 10, 0)], 3)
        for i, v in enumerate((0.0, 0.0, 0.0, 0.1, 0.25, 0.42, 0.65, 0.85, 1.0, 1.0, 1.0)):
            b.Knots[i] = v
        tol = 0.01
        before = native._native_calls
        refitted = tween(a, b, 1, method="Refit", sample_number=200, tolerance=tol)[0]
        self.assertGreater(native._native_calls, before)
        self.assertTrue(refitted.IsValid)
        self.assertEqual(refitted.Degree, 3)
        k = refitted.Knots.ToList()
        inner = len(refitted.Points) - 4
        self.assertEqual(len(k), len(refitted.Points) + 2)
        self.assertTrue(all(abs(x) < 1e-10 for x in k[:3]))
        self.assertTrue(all(abs(x - 1.0) < 1e-10 for x in k[3 + inner:]))
        self.assertTrue(all(abs(k[3 + i] - (i + 1) / (inner + 1)) < 1e-10 for i in range(inner)))
        sampled = tween(a, b, 1, method="SamplePoints", sample_number=100)[0]
        prep_s = nearest.PreparedCurve(sampled)
        along = native_arclength.PreparedLength(refitted)
        ref_len = along.total
        max_dev = max(
            prep_s.closest(refitted.PointAt(along.parameter_at(ref_len * i / 199))).distance
            for i in range(200)
        )
        self.assertLessEqual(max_dev, tol)
        tweens3 = tween(a, b, 3, method="Refit", sample_number=200, tolerance=tol)
        self.assertEqual(len(tweens3), 3)
        prep_a = nearest.PreparedCurve(a)
        for i in range(50):
            u = i / 49.0
            d0, d1, d2 = (prep_a.closest(c.PointAt(c.Domain.T0 + u * (c.Domain.T1 - c.Domain.T0))).distance
                          for c in tweens3)
            self.assertLess(d0, d1)
            self.assertLess(d1, d2)
        with self.assertRaises(ValueError):
            tween(a, b, 1, method="Refit", sample_number=200, tolerance=0.0)

    @staticmethod
    def _lobe_nurbs_data(lobes, y_base, amp):
        cvs = [0.0, y_base, 0.0, 1.0]
        for k in range(lobes):
            x0 = float(k)
            cvs.extend([
                x0 + 0.15, y_base, 0.0, 1.0,
                x0 + 0.35, y_base + amp, 0.0, 1.0,
                x0 + 0.5, y_base + amp, 0.0, 1.0,
                x0 + 0.65, y_base + amp, 0.0, 1.0,
                x0 + 0.85, y_base, 0.0, 1.0,
                x0 + 1.0, y_base, 0.0, 1.0,
            ])
        knots = [0.0, 0.0, 0.0]
        for k in range(lobes):
            if k > 0:
                knots.extend([float(k)] * 3)
            knots.extend([k + 0.5] * 3)
        knots.extend([float(lobes)] * 3)
        return (4, False, knots, cvs)

    def test_refit_nurbs_between_samples_excursion_and_adaptive_refit(self):
        # 199 translated lobes with 200 equal-length samples: the first fit, a straight line y=5.0,
        # has zero sampled error on 200 trough points, yet exact qualification must reject it.
        a199 = self._lobe_nurbs_data(199, 0.0, 1.5)
        b199 = self._lobe_nurbs_data(199, 10.0, 1.5)
        with self.assertRaisesRegex(ValueError, "Refit could not converge within document tolerance"):
            native.refit_nurbs(
                a199, b199, 1, degree=3, tolerance=0.01, closed=False,
                samples=200,
            )

        # 19 translated lobes with 20 equal-length samples: the first fit, a straight line y=5.0,
        # must be rejected and adaptively refined to capture the 0.8-unit excursions.
        a19 = self._lobe_nurbs_data(19, 0.0, 0.8)
        b19 = self._lobe_nurbs_data(19, 10.0, 0.8)
        ctrls, knots = native.refit_nurbs(
            a19, b19, 1, degree=3, tolerance=0.01, closed=False,
            samples=20,
        )
        self.assertGreater(len(ctrls[0]), 4)
        self.assertEqual(len(knots), len(ctrls[0]) + 2)

    @unittest.skipIf(r3 is None, "rhino3dm unavailable")
    def test_refit_tweens_between_samples_excursion(self):
        from narwhal3d import nearest

        def make_lobe_curve(lobes, y_base, amp):
            order, _, knots, cvs = self._lobe_nurbs_data(lobes, y_base, amp)
            crv = r3.NurbsCurve(3, False, order, len(cvs) // 4)
            for i in range(len(cvs) // 4):
                crv.Points[i] = r3.Point4d(cvs[4 * i], cvs[4 * i + 1], cvs[4 * i + 2], cvs[4 * i + 3])
            for i, k in enumerate(knots):
                crv.Knots[i] = k
            return crv

        a199 = make_lobe_curve(199, 0.0, 1.5)
        b199 = make_lobe_curve(199, 10.0, 1.5)
        with self.assertRaisesRegex(ValueError, "Refit could not converge within document tolerance"):
            tween(a199, b199, 1, method="Refit", sample_number=200, tolerance=0.01)

        a19 = make_lobe_curve(19, 0.0, 0.8)
        b19 = make_lobe_curve(19, 10.0, 0.8)
        tol = 0.01
        refitted = tween(a19, b19, 1, method="Refit", sample_number=20, tolerance=tol)[0]
        self.assertGreater(len(refitted.Points), 4)
        prep_r = nearest.PreparedCurve(refitted)
        for k in range(19):
            t = k + 0.5
            mid_pt = r3.Point3d(
                0.5 * (a19.PointAt(t).X + b19.PointAt(t).X),
                0.5 * (a19.PointAt(t).Y + b19.PointAt(t).Y),
                0.5 * (a19.PointAt(t).Z + b19.PointAt(t).Z),
            )
            self.assertLessEqual(prep_r.closest(mid_pt).distance, tol)


if __name__ == "__main__":
    unittest.main()
