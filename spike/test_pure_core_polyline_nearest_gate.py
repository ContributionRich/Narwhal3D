#!/usr/bin/env python3
"""Qualification contract for the polyline nearest export (narwhal_pure_core_nearest_on_polyline).

scripts/check_pure_core.py probes the built library. This test pins the behaviour around it:
the probe accepts the library named by NARWHAL_PURE_CORE with the pinned witness answers,
refuses a library without the export. native_nearest no longer routes through it: every
platform searches a polyline from its record with narwhal_pure_core_nearest_on_curve_record,
which runs the same Rust evaluator (native/pure_core/tests/nearest_record_golden.rs compares
it with the SDK within 1e-9), so no SDK callback and no parity gate remain. Run with the
bundled runtime:
  NARWHAL_PURE_CORE=$PWD/native/pure_core/target/x86_64-unknown-linux-gnu/release/libnarwhal_pure_core.so \
      tools/blender-patched/5.2/python/bin/python3.13 spike/test_pure_core_polyline_nearest_gate.py
"""
import importlib.util
import os
from pathlib import Path
import platform
import sys
import types

import rhino3dm as r3

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts"))
import check_pure_core as gate  # noqa: E402

LIBRARY = os.environ.get("NARWHAL_PURE_CORE", "")
checks = []


def check(ok, label):
    checks.append((bool(ok), label))
    print(f"  {'ok  ' if ok else 'FAIL'} {label}")


def load(name):
    pkg = sys.modules.setdefault("narwhal3d", types.ModuleType("narwhal3d"))
    pkg.__path__ = [str(ROOT / "narwhal3d")]
    spec = importlib.util.spec_from_file_location(
        f"narwhal3d.{name}", ROOT / "narwhal3d" / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    setattr(pkg, name, module)
    spec.loader.exec_module(module)
    return module


def refused(path):
    try:
        gate.probe_pure_core_polyline_nearest(Path(path))
    except ValueError:
        return True
    return False


print("\n-- probe: the named library gives the pinned witness answers --")
if not (LIBRARY and Path(LIBRARY).is_file()):
    check(False, "NARWHAL_PURE_CORE names the built library")
else:
    try:
        identity = gate.probe_pure_core_polyline_nearest(Path(LIBRARY))
    except ValueError as exc:
        identity = str(exc)
    check(identity == gate.PURE_CORE_POLYLINE_NEAREST_IDENTITY,
          "the witness answers match the pinned digest, and the refusals their pinned statuses")

print("\n-- a library without the export, or no library, is refused --")
check(refused(ROOT / "no-such-library.so"), "a missing library is refused")
LIBM = next((p for p in ("/lib64/libm.so.6", "/usr/lib64/libm.so.6",
                         "/usr/lib/x86_64-linux-gnu/libm.so.6") if os.path.isfile(p)), None)
if sys.platform == "linux" and LIBM:
    check(refused(LIBM), "libm, which lacks the pure-core exports, is refused")
else:
    print("  skip libm negative (not Linux, or no libm found)")

print("\n-- native_nearest: polylines are searched from their record on every platform --")
if not LIBRARY:
    check(False, "NARWHAL_PURE_CORE names the library for the routing checks")
else:
    os.environ["NARWHAL_PURE_CORE"] = LIBRARY
    load("nurbs_data")
    native = load("native_nearest")
    rect = r3.PolylineCurve([r3.Point3d(*p) for p in
                             ((0, 0, 0), (4, 0, 0), (4, 2, 0), (0, 2, 0), (0, 0, 0))])
    expected = (0.5, (2.0, 0.0, 0.0), 1.0, False)
    real_platform, real_machine = sys.platform, platform.machine
    try:
        for plat, machine in ((real_platform, real_machine()), ("win32", "AMD64"), ("linux", "aarch64")):
            sys.platform, platform.machine = plat, (lambda m=machine: m)
            callbacks = native._native_callback_calls
            packed = native.pack(rect)
            check(isinstance(packed, native.RecordCurve)
                  and native.search(packed, (2.0, -1.0, 0.0)) == expected
                  and native._native_callback_calls == callbacks,
                  f"{plat}/{machine}: a Rectangle is answered from its record, with no SDK callback")
    finally:
        sys.platform, platform.machine = real_platform, real_machine

failed = sum(not ok for ok, _ in checks)
print(f"\n{len(checks) - failed}/{len(checks)} passed")
raise SystemExit(1 if failed else 0)
