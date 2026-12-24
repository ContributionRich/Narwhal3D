"""Required catenary v2 and mode-planner host-adapter smoke: live curve check, loader/ABI/corrupt-output faults.

All 42 frozen numeric cases (Linux & Windows MSVC), 13x3 non-finite/overflow/null/capacity
boundaries, analytic cosh locus, and C1 knot continuity live in Rust (`catenary_golden.rs`,
`catenary_boundary.rs`, `curve_construction_host_cases.rs`).
"""
import importlib.util
import math
import os
import platform
import sys
from pathlib import Path
import tempfile
import types
from unittest.mock import patch

from test_coil_owned import ROOT, native, load, doubles, packed, raises

plan = native.catenary_plan
FIXTURES = ROOT / "native/pure_core/tests/fixtures"
WINDOWS_MSVC = (sys.platform == "win32" and platform.machine().lower() in ("amd64", "x86_64")
                and "MSC" in platform.python_compiler())


def _frame_0_0():
    suffix = "windows_msvc" if WINDOWS_MSVC else "linux"
    for row in (FIXTURES / f"catenary_numeric_{suffix}.txt").read_text().splitlines():
        if row.startswith("frame_0_0|"):
            f = row.split("|")
            v = doubles(f[1])
            args = (v[:3], v[3:6], v[6:9], v[9:12], v[12])
            ans = (doubles(f[3]), doubles(f[4]), int(f[5]), doubles(f[6])[0])
            return args, ans, suffix
    raise AssertionError("missing frame_0_0 row")


def main():
    args, expected, suffix = _frame_0_0()
    assert packed(plan(*args)) == packed(expected)
    assert not (ROOT / "narwhal3d/catenary.py").exists()  # retired (#1299)

    # Live rhino3dm curve evaluation smoke when rhino3dm is present.
    if importlib.util.find_spec("rhino3dm") is not None:
        host_row = next(r for r in (FIXTURES / f"catenary_host_{suffix}.txt").read_text().splitlines()
                        if r.startswith("frame_0_0|"))
        _, params, points, derivatives = host_row.split("|")
        curve = native.plan_curve(plan(*args))
        assert curve.IsValid and curve.Degree == 3 and not curve.IsPolyline()
        xyz, dxyz = [], []
        for u in doubles(params):
            t = curve.Domain.T0 + (curve.Domain.T1 - curve.Domain.T0) * u
            pt, dv = curve.PointAt(t), curve.DerivativeAt(t, 1)[1]
            xyz.extend((pt.X, pt.Y, pt.Z))
            dxyz.extend((dv.X, dv.Y, dv.Z))
        assert packed((xyz, dxyz, 0, 0.0)) == packed((doubles(points), doubles(derivatives), 0, 0.0))

    # Python tuple-length marshalling refusals.
    for index in range(4):
        for point in ((), (0.0, 1.0), (0.0, 1.0, 2.0, 3.0)):
            invalid = list(args)
            invalid[index] = point
            raises(ValueError, "three coordinates", lambda: plan(*invalid))

    # Required v2 loader, stale/v1-only ABI refusal, and CDLL lock contract.
    real_fn = native._catenary_binding_for_library()
    with tempfile.TemporaryDirectory() as scratch:
        path = Path(scratch) / "missing-library"
        with patch.dict(os.environ, {"NARWHAL_PURE_CORE": str(path)}):
            native._reset_for_tests()
            for _ in range(2):
                raises(RuntimeError, "required catenary native v2", lambda: plan(*args))
        path.touch()
        libraries = (
            types.SimpleNamespace(),
            types.SimpleNamespace(narwhal_pure_core_abi_version=lambda: 99),
            types.SimpleNamespace(narwhal_pure_core_abi_version=lambda: 1,
                                  narwhal_pure_core_catenary_plan=real_fn),
        )
        for library in libraries:
            with patch.dict(os.environ, {"NARWHAL_PURE_CORE": str(path)}), \
                    patch.object(native.ctypes, "CDLL", return_value=library):
                native._reset_for_tests()
                raises(RuntimeError, "required catenary native v2", lambda: plan(*args))
        good = types.SimpleNamespace(narwhal_pure_core_abi_version=lambda: 1,
                                     narwhal_pure_core_catenary_plan_v2=real_fn)

        def load_complete(_path_str):
            assert native._catenary_signature != str(path)
            return good

        with patch.dict(os.environ, {"NARWHAL_PURE_CORE": str(path)}), \
                patch.object(native.ctypes, "CDLL", side_effect=load_complete):
            native._reset_for_tests()
            assert packed(plan(*args)) == packed(expected)
    native._reset_for_tests()
    assert packed(plan(*args)) == packed(expected)

    # All 13 corrupt-output protocol fault checks.
    def fake(damage):
        def invoke(*call):
            poles, pc, knots, kc = call[5:9]
            for i, v in enumerate(expected[0]):
                poles[i] = v
            for i, v in enumerate(expected[1]):
                knots[i] = v
            for out, val in zip(call[9:], (len(expected[0]), len(expected[1]), expected[2], expected[3], 0)):
                out._obj.value = val
            if damage == "pole_capacity": call[9]._obj.value = pc + 1
            elif damage == "knot_capacity": call[10]._obj.value = kc + 1
            elif damage == "span": call[11]._obj.value = 7
            elif damage == "deviation": call[12]._obj.value = float("nan")
            elif damage == "tolerance": call[12]._obj.value = call[4] * 2
            elif damage == "pole": poles[0] = float("inf")
            elif damage == "knots": knots[4] = -1.0
            elif damage == "start": knots[0] = -0.1
            elif damage == "end": knots[len(expected[1]) - 1] = 1.1
            elif damage == "success_reason": call[13]._obj.value = 2
            elif damage == "unknown_reason":
                call[13]._obj.value = 99
                return -2
            elif damage == "mismatched_reason":
                call[13]._obj.value = 5
                return -2
            elif damage == "capacity_status":
                return -3
            return 0
        return invoke

    for damage in ("pole_capacity", "knot_capacity", "span", "deviation", "tolerance", "pole",
                   "knots", "start", "end", "success_reason", "unknown_reason", "mismatched_reason", "capacity_status"):
        before = native._native_catenary_calls
        with patch.object(native, "_catenary_binding_for_library", return_value=fake(damage)):
            raises(RuntimeError, "required catenary native planner", lambda: plan(*args))
        assert native._native_catenary_calls == before
    # Mode planner (Length/Parameter/Apex) host adapter. Solver geometry, analytic
    # closed forms and reason codes live in native/pure_core/src/catenary.rs unit tests;
    # here: the reply tuple, the reason -> message table, and missing-library refusal.
    mode = native.catenary_mode_plan
    ends = ((-5.0, 0.0, 0.0), (5.0, 0.0, 0.0), (0.0, -1.0, 0.0))
    before = native._native_catenary_calls
    poles, knots, spans, dev, apex, param, length = mode("Parameter", *ends, 3.0, 1e-4)
    assert native._native_catenary_calls == before + 1
    assert len(poles) == 3 * (3 * spans + 1) and len(knots) == len(poles) // 3 + 2
    assert tuple(poles[:3]) == ends[0] and tuple(poles[-3:]) == ends[1]
    assert param == 3.0 and abs(length - 6.0 * math.sinh(5.0 / 3.0)) < 1e-10
    assert abs(apex[1] + 3.0 * (math.cosh(5.0 / 3.0) - 1.0)) < 1e-10 and dev <= 1e-4
    for args, fragment in (
        (("Length", *ends, 10.0, 1e-3), "greater than the chord length"),
        (("Parameter", *ends, 0.0, 1e-3), "parameter must be positive"),
        (("Apex", (0.0, 0.0, 0.0), (10.0, 3.0, 0.0), (5.0, -5.0, 0.0), (5.0, 1.0, 0.0), 1e-3),
         "strictly below both endpoints"),
        (("Parameter", (0.0, 0.0, 0.0), (0.0, -5.0, 0.0), (0.0, -10.0, 0.0), 2.0, 1e-3),
         "non-zero horizontal span"),
        (("Length", *ends, float("nan"), 1e-3), "must be finite"),
        (("Sideways", *ends, 12.0, 1e-3), "unsupported catenary mode"),
    ):
        raises(ValueError, fragment, lambda: mode(*args))
    with tempfile.TemporaryDirectory() as td:
        with patch.dict(os.environ, {"NARWHAL_PURE_CORE": str(Path(td) / "missing_pure_core")}):
            native._reset_for_tests()
            raises(RuntimeError, "required catenary mode native v1", lambda: mode("Length", *ends, 12.0, 1e-3))
    native._reset_for_tests()
    print("PASS: catenary v2 host-adapter smoke (exact frame_0_0, malformed triples, loader/ABI/corrupt-output faults)")


if __name__ == "__main__":
    main()
