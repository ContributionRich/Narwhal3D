"""Required coil host-adapter smoke: live plan_curve, loader/ABI/symbol/output faults.

Full 33-case bit-exact numeric parity (Linux & Windows MSVC), analytic helix deviation,
C1 continuity, flat spiral, and loose-span checks live in Rust (`coil_golden.rs`,
`curve_construction_host_cases.rs`).
"""
import importlib.util
import os
from pathlib import Path
import struct
import sys
import tempfile
import types
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
pkg = types.ModuleType("narwhal3d")
pkg.__path__ = [str(ROOT / "narwhal3d")]
sys.modules["narwhal3d"] = pkg


def load(name):
    spec = importlib.util.spec_from_file_location(
        "narwhal3d." + name, ROOT / "narwhal3d" / (name + ".py"))
    mod = importlib.util.module_from_spec(spec)
    sys.modules["narwhal3d." + name] = mod
    setattr(pkg, name, mod)
    spec.loader.exec_module(mod)
    return mod


native = load("native_coil")


def doubles(text):
    return tuple(struct.unpack(">d", bytes.fromhex(v))[0] for v in text.split(","))


def packed(plan):
    return (b"".join(struct.pack(">d", v) for v in plan[0]),
            b"".join(struct.pack(">d", v) for v in plan[1]),
            plan[2], struct.pack(">d", plan[3]))


def raises(kind, message, fn):
    try:
        fn()
    except kind as exc:
        assert message in str(exc), (message, str(exc))
    else:
        raise AssertionError("expected " + kind.__name__ + ": " + message)


def _helix_case():
    # One portable answer on every platform (coil_numeric.portable leaves this row as is).
    fixture = ROOT / "native/pure_core/tests/fixtures/coil_numeric.txt"
    for line in fixture.read_text().splitlines():
        if line.startswith("helix|"):
            f = line.split("|")
            v = doubles(f[1])
            args = (v[:3], v[3:6], v[6:9], *v[9:12], bool(v[12]), v[13], bool(v[14]))
            ans = (doubles(f[3]), doubles(f[4]), int(f[5]), doubles(f[6])[0])
            return args, ans
    raise AssertionError("missing helix fixture row")


def main():
    args, expected = _helix_case()
    actual = native.plan(*args)
    assert packed(actual) == packed(expected)
    if importlib.util.find_spec("rhino3dm") is not None:
        curve = native.plan_curve(actual)
        assert curve.IsValid and curve.Degree == 3 and not curve.IsPolyline()
        assert not curve.IsRational and tuple(curve.Knots.ToList()) == expected[1]
        points = [c for p in curve.Points for c in (p.X, p.Y, p.Z, p.W)]
        assert points == [c for i in range(0, len(expected[0]), 3)
                          for c in (*expected[0][i:i + 3], 1.0)]
    assert not (ROOT / "narwhal3d/coil.py").exists()  # retired (#1298)
    assert native.MAX_TURNS == 1000.0 and native.MAX_SPANS_PER_TURN == 96

    for point_index in range(3):
        for bad in ((), (0.0, 1.0), (0.0, 1.0, 2.0, 3.0)):
            malformed = list(args)
            malformed[point_index] = bad
            raises(ValueError, "coil parameters must be finite", lambda: native.plan(*malformed))

    real_fn = native._coil_binding()
    with tempfile.TemporaryDirectory() as scratch:
        missing = str(Path(scratch) / "missing-native-library")
        with patch.dict(os.environ, {"NARWHAL_PURE_CORE": missing}):
            native._reset_for_tests()
            for _ in range(2):
                raises(RuntimeError, "required coil native library", lambda: native.plan(*args))
        present = Path(scratch) / "stale-library"
        present.touch()
        ver = lambda v: types.SimpleNamespace(narwhal_pure_core_abi_version=lambda: v)
        for stale in (ver(99), types.SimpleNamespace(), ver(1)):
            with patch.dict(os.environ, {"NARWHAL_PURE_CORE": str(present)}), \
                    patch.object(native.ctypes, "CDLL", return_value=stale):
                native._reset_for_tests()
                raises(RuntimeError, "required coil native library", lambda: native.plan(*args))
        good = types.SimpleNamespace(narwhal_pure_core_abi_version=lambda: 1,
                                     narwhal_pure_core_coil_plan=real_fn)

        def loading_library(_path):
            assert native._signature != str(present)
            return good

        with patch.dict(os.environ, {"NARWHAL_PURE_CORE": str(present)}), \
                patch.object(native.ctypes, "CDLL", side_effect=loading_library):
            native._reset_for_tests()
            assert packed(native.plan(*args)) == packed(expected)
    native._reset_for_tests()
    assert packed(native.plan(*args)) == packed(expected)

    for code, kind, message in ((-2, ValueError, "axis and radial direction must be non-zero"),
                                (-4, ValueError, "requested coil tolerance was not achieved"),
                                (-3, RuntimeError, "invalid plan"),
                                (0, RuntimeError, "invalid plan")):
        with patch.object(native, "_coil_binding", return_value=lambda *a, c=code: c):
            raises(kind, message, lambda: native.plan(*args))

    def fake_plan(damage):
        def invoke(*call):
            poles, pole_cap, knots, knot_cap = call[9:13]
            for i, value in enumerate(expected[0]):
                poles[i] = value
            for i, value in enumerate(expected[1]):
                knots[i] = value
            for out, val in zip(call[13:], (len(expected[0]), len(expected[1]), expected[2], expected[3])):
                out._obj.value = val
            if damage == "pole_capacity": call[13]._obj.value = pole_cap + 1
            elif damage == "knot_capacity": call[14]._obj.value = knot_cap + 1
            elif damage == "spans": call[15]._obj.value += 1
            elif damage == "deviation": call[16]._obj.value = float("nan")
            elif damage == "tolerance": call[16]._obj.value = call[7] * 2
            elif damage == "nonfinite_pole": poles[0] = float("inf")
            elif damage == "knot_order": knots[4] = -1.0
            elif damage == "knot_start": knots[0] = -0.1
            elif damage == "knot_end": knots[len(expected[1]) - 1] = 1.1
            return 0
        return invoke

    for damage in ("pole_capacity", "knot_capacity", "spans", "deviation", "tolerance",
                   "nonfinite_pole", "knot_order", "knot_start", "knot_end"):
        with patch.object(native, "_coil_binding", return_value=fake_plan(damage)):
            raises(RuntimeError, "invalid plan", lambda: native.plan(*args))
    print("PASS: coil host-adapter smoke (exact helix, malformed triples, loader/ABI/symbol/output faults)")


if __name__ == "__main__":
    main()
