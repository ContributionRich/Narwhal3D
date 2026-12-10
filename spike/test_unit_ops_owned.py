"""Minimal Python host-adapter smoke and fault-injection contract for native_unit_ops.py & units.py.

Pure 576-pair arithmetic, 4,437 parse grammar rows, 1,113,984 Unicode 15.1 codepoints,
500 angle grid pairs, and raw ABI bounds live in `native/pure_core/tests/unit_golden.rs`.
This suite retains Python-owned host assertions: loader/ABI/export fail-closed,
ctypes response fault validation (19 parse faults + scalar faults + invocation errors),
Unicode 15.1 gate, binding cache/lock/packaged switching, Python coercion/evaluation
order (`__bool__`/`__str__`/`__float__` probes), delegation, and missing-native refusals.
"""
import ast
import ctypes as C
import importlib.util
import math
import os
from pathlib import Path
import struct
import sys
import unittest
from unittest import mock

ROOT = Path(__file__).resolve().parents[1]
FIXTURES = ROOT / "native/pure_core/tests/fixtures"
_HOST = ast.literal_eval((FIXTURES / "unit_host.txt").read_text(encoding="utf-8"))
NAMES = (
    "Angstroms", "Nanometers", "Microns", "Millimeters", "Centimeters", "Decimeters",
    "Meters", "Dekameters", "Hectometers", "Kilometers", "Megameters", "Gigameters",
    "Microinches", "Mils", "Inches", "Feet", "Yards", "Miles", "PrinterPoints",
    "PrinterPicas", "NauticalMiles", "AstronomicalUnits", "LightYears", "Parsecs",
    "CustomUnits",
)


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


native = load("unit_ops_owned", ROOT / "narwhal3d/native_unit_ops.py")


def outcome(fn, *args):
    try:
        value = fn(*args)
        if isinstance(value, float):
            return ("float", "nan" if math.isnan(value) else struct.pack("!d", value))
        return ("ok", value)
    except Exception as exc:  # noqa: BLE001
        return (type(exc).__name__, str(exc))


def parse(text):
    return native.parse_unit(text, NAMES)


def load_live():
    name = "unit_ops_live_public"
    try:
        return load(name, ROOT / "narwhal3d/units.py")
    except BaseException:
        sys.modules.pop(name, None)
        raise


class UnitOpsHost(unittest.TestCase):
    def test_parse_error_rendering_and_bounds_smoke(self):
        self.assertEqual(outcome(parse, "x" * 4097), ("ValueError", "unit input exceeds 4096 codepoints (OURS)"))
        # Verify representative error classes (empty, unknown, ambiguous, surrogate) match BEFORE records.
        seen = set()
        for line in (FIXTURES / "unit_parse.txt").read_text(encoding="utf-8").splitlines():
            text_h, status, _, _, _, result_h = line.split("\t")
            if status == "0" or status in seen:
                continue
            seen.add(status)
            text = "" if text_h == "-" else bytes.fromhex(text_h).decode("utf8", "surrogatepass")
            captured = ast.literal_eval(bytes.fromhex(result_h).decode("utf8", "surrogatepass"))
            self.assertEqual(outcome(parse, text), captured, repr(text))
            if seen == {"1", "2", "3"}:
                break
        self.assertEqual(seen, {"1", "2", "3"})

    def test_loader_and_response_fail_closed(self):
        for library in [object(), mock.Mock(narwhal_pure_core_abi_version=mock.Mock(return_value=99))]:
            with mock.patch.object(native.C, "CDLL", return_value=library):
                with self.assertRaises(RuntimeError):
                    native._bindings(("env", "fake-" + str(id(library))))

        class MissingExports:
            narwhal_pure_core_abi_version = mock.Mock(return_value=1)

        with mock.patch.object(native.C, "CDLL", return_value=MissingExports()):
            with self.assertRaises(RuntimeError):
                native._bindings(("env", "missing-exports"))

        for status in [-1, 7, 1000]:
            binding = native._Binding(("env", "fake"), object(), lambda *a: status, lambda *a: status, lambda *a: status)
            with mock.patch.object(native, "_native", return_value=binding):
                for fn, args in [(parse, ("mm",)), (native.angle_factor, ("degrees",)), (native.scale, (1.0, 1.0, 1.0))]:
                    with self.assertRaises(RuntimeError):
                        fn(*args)

        binding = native._native()
        with mock.patch.object(native, "Path", side_effect=AssertionError("warm Path")), \
             mock.patch.object(native.C, "CDLL", side_effect=AssertionError("warm load")):
            self.assertIs(native._native(), binding)

    def test_parse_response_metadata_faults(self):
        def fake(rc, ident, bits, payload, size=None):
            def invoke(text, length, out_id, out_mask, raw, cap, out_size):
                C.cast(out_id, C.POINTER(C.c_uint32))[0] = ident
                C.cast(out_mask, C.POINTER(C.c_uint32))[0] = bits
                C.cast(out_size, C.POINTER(C.c_size_t))[0] = len(payload) if size is None else size
                C.memmove(raw, payload, len(payload))
                return rc
            return native._Binding(("env", "fake"), object(), invoke, None, None)

        faults = [
            (0, 25, 0, b"mm", None), (0, 0, 1, b"mm", None), (1, 1, 0, b"", None),
            (1, 0, 1, b"", None), (1, 0, 0, b"m", None), (2, 1, 0, b"mm", None),
            (2, 0, 1, b"mm", None), (3, 1, 3, b"mm", None), (3, 0, 1, b"mm", None),
            (3, 0, 1 << 25, b"mm", None), (0, 3, 0, b"mm", 16385), (0, 3, 0, b"mm", 3),
            (0, 3, 0, b"\xff", None), (0, 3, 0, b"\xc0\x80", None), (0, 3, 0, b"m\x00", None),
            (0, 3, 0, b" m", None), (0, 3, 0, b"", None), (2, 0, 0, b"m", None),
            (True, 3, 0, b"mm", None),
        ]
        for values in faults:
            with self.subTest(values=values), mock.patch.object(native, "_native", return_value=fake(*values)):
                with self.assertRaises(RuntimeError):
                    parse(" " if values[0] == 1 else "mm")

    def test_scalar_response_faults_and_invocation_errors(self):
        def scalar(rc, value):
            def invoke(*args):
                if value is not None:
                    C.cast(args[-1], C.POINTER(C.c_double))[0] = value
                return rc
            return invoke

        for rc, value in [(0, None), (0, 0.0), (0, -1.0), (0, math.inf), (0, math.nan), (2, 1.0), (6, None), (True, 1.0)]:
            binding = native._Binding(("env", "fake"), object(), None, scalar(rc, value), None)
            with self.subTest(rc=rc, value=value), mock.patch.object(native, "_native", return_value=binding):
                with self.assertRaises(RuntimeError):
                    native.angle_factor("degrees")

        for rc, value, st in [(6, None, 1.0), (6, 0.0, 0.0), (2, None, 1.0), (0, 1.0, 0.0), (True, 1.0, 1.0)]:
            binding = native._Binding(("env", "fake"), object(), None, None, scalar(rc, value))
            with mock.patch.object(native, "_native", return_value=binding):
                with self.assertRaises(RuntimeError):
                    native.scale(1.0, 1.0, st)

        for error in [C.ArgumentError("bad"), OSError("bad"), ValueError("bad")]:
            fn = mock.Mock(side_effect=error)
            binding = native._Binding(("env", "fake"), object(), fn, fn, fn)
            with mock.patch.object(native, "_native", return_value=binding):
                for method, args in [(parse, ("mm",)), (native.angle_factor, ("degrees",)), (native.scale, (1.0, 1.0, 1.0))]:
                    with self.assertRaisesRegex(RuntimeError, "native invocation failed"):
                        method(*args)

    def test_unicode_gate_and_binding_cache_no_fallback(self):
        b = native._native()
        for version in ["14.0.0", "15.0.0", "16.0.0"]:
            with mock.patch.object(native.unicodedata, "unidata_version", version):
                for fn, args in [(parse, ("mm",)), (native.angle_factor, ("degrees",)), (native.scale, (1.0, 1.0, 1.0))]:
                    with self.assertRaisesRegex(RuntimeError, "Unicode 15.1.0 required"):
                        fn(*args)

        self.assertIs(b, native._native())
        self.assertEqual(b.signature, native._signature())
        for value in ["", "/missing/unit-ops-native.so"]:
            with mock.patch.dict(os.environ, {"NARWHAL_PURE_CORE": value}):
                with self.assertRaisesRegex(RuntimeError, "no Python fallback"):
                    parse("mm")
        self.assertIs(native._native(), b)

        class ForbiddenLock:
            def __enter__(self):
                raise AssertionError("warm lock")
            def __exit__(self, *args):
                return False

        with mock.patch.object(native, "_LOCK", ForbiddenLock()), \
             mock.patch.object(native, "Path", side_effect=AssertionError("warm Path")), \
             mock.patch.object(native.C, "CDLL", side_effect=AssertionError("warm CDLL")):
            self.assertIs(native._native(), b)

        with mock.patch.object(native.C, "CDLL", side_effect=AssertionError("empty env loaded")):
            with self.assertRaises(RuntimeError):
                native._bindings(("env", ""))

        selected = b.signature[1] if b.signature[0] == "env" else native._PACKAGED
        native._bindings(("env", selected))
        with mock.patch.object(native, "_PACKAGED", selected):
            packaged = native._bindings(("packaged", None))
            self.assertEqual(packaged.signature, ("packaged", None))
            self.assertIs(native._BINDING, packaged)
            self.assertIsNot(packaged, b)
        self.assertEqual(native._native().signature, b.signature)


class LiveUnitsHost(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.live = load_live()

    def test_live_public_surface_and_coercion_order(self):
        self.assertEqual(self.live.UNIT_SCALE_SOURCE, "rust")
        self.assertEqual(self.live.UNIT_MEMBERS, _HOST["test_live_public_parse_and_errors:278"][0])
        self.assertEqual(self.live.list_units(), _HOST["test_live_public_parse_and_errors:279"][0])
        self.assertEqual(self.live.list_units(False), _HOST["test_live_public_parse_and_errors:280"][0])
        self.assertEqual(self.live.ANGLE_FACTORS, _HOST["test_live_public_parse_and_errors:281"][0])

        class Probe:
            def __init__(self, events, truth, text, fail):
                self.events, self.truth, self.text, self.fail = (events, truth, text, fail)
            def __bool__(self):
                self.events.append("bool")
                if self.fail == "bool":
                    raise ValueError("bool probe")
                return self.truth
            def __str__(self):
                self.events.append("str")
                if self.fail == "str":
                    raise TypeError("str probe")
                return self.text

        exp_iter = iter(_HOST["test_live_parse_coercion_order_and_errors:327"])
        for truth in [False, True]:
            for text in ["mm", "p", "bad", "Km", None]:
                for fail in [None, "bool", "str"]:
                    events = []
                    res = (outcome(self.live.parse_unit, Probe(events, truth, text, fail)), events)
                    self.assertEqual(res, next(exp_iter))
        self.assertEqual(list(exp_iter), [])

    def test_live_convert_and_angle_evaluation_order(self):
        class FloatProbe:
            def __init__(self, events, label, value, fail=False):
                self.events, self.label, self.value, self.fail = (events, label, value, fail)
            def __float__(self):
                self.events.append("float:" + self.label)
                if self.fail:
                    raise ValueError("coercion:" + self.label)
                return self.value
            def __repr__(self):
                return "<FloatProbe>"

        exp_conv = iter(_HOST["test_live_convert_error_evaluation_order:377"])
        for a, b in [("Millimeters", "Inches"), ("CustomUnits", "Millimeters"), ("Millimeters", "CustomUnits"),
                     ("CustomUnits", "CustomUnits"), ("bad", "CustomUnits"), ("CustomUnits", "bad"), ("None", "Unset")]:
            for vf in [False, True]:
                for cf in [False, True]:
                    events = []
                    resolve = self.live._resolve
                    def observed(name, custom_value=None, ev=events, r=resolve):
                        ev.append("resolve:" + name)
                        return r(name, custom_value)
                    with mock.patch.object(self.live, "_resolve", side_effect=observed):
                        res = outcome(self.live.convert, FloatProbe(events, "value", 1.25, vf), a, b, FloatProbe(events, "custom", 0.125, cf))
                    self.assertEqual((res, events), next(exp_conv))
        self.assertEqual(list(exp_conv), [])

        exp_cust = iter(_HOST["test_live_convert_custom_invalid:348"])
        exp_scale = iter(_HOST["test_live_convert_custom_invalid:350"])
        names = ["Millimeters", "Inches", "CustomUnits", "None", "Unset", "bad", None, [], {}]
        for a in names:
            for b in names:
                for custom in [None, 0.0, -0.0, -0.25, 0.125, "2.5", "bad", math.inf, math.nan]:
                    for value in [1.25, "bad", None, []]:
                        self.assertEqual(outcome(self.live.convert, value, a, b, custom), next(exp_cust))
            for custom in [None, 0.0, "bad", 0.125]:
                self.assertEqual(outcome(self.live.unit_scale_mm, a, custom), next(exp_scale))
        self.assertEqual(list(exp_cust), [])
        self.assertEqual(list(exp_scale), [])

        exp_ang_host = iter(_HOST["test_live_angles_nine_pairs_and_host_coercions:390"])
        angle_names = [" DEGREES ", "\x1cRadians\xa0", "gradians", "degree", "d", None, [], "İ", "\ud800"]
        for a in angle_names:
            for b in angle_names:
                for value in [1.0, "bad", None]:
                    self.assertEqual(outcome(self.live.convert_angle, value, a, b), next(exp_ang_host))
        self.assertEqual(list(exp_ang_host), [])

        class AngleProbe:
            def __init__(self, events, label, text, fail=False):
                self.events, self.label, self.text, self.fail = (events, label, text, fail)
            def __float__(self):
                self.events.append("float:" + self.label)
                if self.fail:
                    raise ValueError("float:" + self.label)
                return 90.0
            def __str__(self):
                self.events.append("str:" + self.label)
                if self.fail:
                    raise ValueError("str:" + self.label)
                return self.text
            def __repr__(self):
                self.events.append("repr:" + self.label)
                return "<Probe:" + self.label + ">"

        exp_ang = iter(_HOST["test_live_angles_nine_pairs_and_host_coercions:411"])
        for a, b in [("DEGREES", "radians"), ("bad", "radians"), ("degrees", "bad")]:
            for fv, fa, fb in [(False, False, False), (True, False, False), (False, True, False), (False, False, True)]:
                events = []
                res = outcome(self.live.convert_angle, AngleProbe(events, "value", "unused", fv),
                              AngleProbe(events, "from", a, fa), AngleProbe(events, "to", b, fb))
                self.assertEqual((res, events), next(exp_ang))
        self.assertEqual(list(exp_ang), [])

    def test_live_delegation_and_missing_native_refusals(self):
        adapter = self.live._unit_adapter("native_unit_ops")
        for method, args, adapter_name, expected_args in [
            (self.live.parse_unit, ("not a Python-accepted unit",), "parse_unit", ("not a Python-accepted unit", NAMES)),
            (self.live.convert, (2.0, "Millimeters", "Inches"), "scale", (2.0, 1.0, 25.4)),
            (self.live.convert_angle, (90.0, "degrees", "radians"), "convert_angle", (90.0, "degrees", "radians")),
        ]:
            sentinel = object()
            with mock.patch.object(adapter, adapter_name, return_value=sentinel) as called:
                self.assertIs(method(*args), sentinel)
                called.assert_called_once_with(*expected_args)
            with mock.patch.object(adapter, adapter_name, side_effect=RuntimeError("native-only-probe")) as called:
                with self.assertRaisesRegex(RuntimeError, "native-only-probe"):
                    method(*args)
                called.assert_called_once()

        binding = adapter._native()
        counted = binding._replace(parse=mock.Mock(wraps=binding.parse), angle=mock.Mock(wraps=binding.angle), scale=mock.Mock(wraps=binding.scale))
        with mock.patch.object(adapter, "_native", return_value=counted):
            self.live.parse_unit("mm")
            self.live.convert(2.0, "Millimeters", "Inches")
            self.live.convert_angle(90.0, "degrees", "radians")
        self.assertEqual((counted.parse.call_count, counted.angle.call_count, counted.scale.call_count), (1, 2, 2))

        operations = [
            (self.live.parse_unit, ("mm",)),
            (self.live.convert, (1.0, "Millimeters", "Inches")),
            (self.live.convert_angle, (90.0, "degrees", "radians")),
        ]
        for path in ["", "/missing/live-unit-ops-library.so"]:
            with mock.patch.dict(os.environ, {"NARWHAL_PURE_CORE": path}):
                with self.assertRaises(RuntimeError):
                    load_live()
                for method, args in operations:
                    with self.assertRaises(RuntimeError):
                        method(*args)

        class MissingOps:
            narwhal_pure_core_abi_version = mock.Mock(return_value=1)

        with mock.patch.dict(os.environ, {"NARWHAL_PURE_CORE": "/fake/has-no-unit-ops.so"}), \
             mock.patch.object(adapter.C, "CDLL", return_value=MissingOps()):
            with self.assertRaises(RuntimeError):
                load_live()
            for method, args in operations:
                with self.assertRaisesRegex(RuntimeError, "library/version/export unavailable"):
                    method(*args)
        self.assertEqual(self.live.parse_unit("mm"), "Millimeters")


if __name__ == "__main__":
    unittest.main()
