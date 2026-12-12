"""Release ABI and thin-adapter checks for Rust-owned CPlane Grid Snap."""
import ctypes
import importlib.util
import os
import subprocess
import sys
import tempfile

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
MANIFEST = os.path.join(ROOT, "native", "pure_core", "Cargo.toml")
LIB = os.path.join(ROOT, "native", "pure_core", "target",
                   "x86_64-unknown-linux-gnu", "release",
                   "libnarwhal_pure_core.so")

# Always rebuild the target-pinned release artifact: this suite must never test a
# stale host-target library that predates the additive ABI-1 export.
subprocess.run(
    ["cargo", "+1.95.0", "build", "--release", "--locked", "--offline",
     "--manifest-path", MANIFEST, "--target", "x86_64-unknown-linux-gnu"],
    cwd=ROOT, check=True,
)
os.environ["NARWHAL_PURE_CORE"] = LIB

spec = importlib.util.spec_from_file_location(
    "narwhal_native_test_pure", os.path.join(ROOT, "narwhal3d", "native_pure.py"))
native = importlib.util.module_from_spec(spec)
sys.modules[spec.name] = native
spec.loader.exec_module(native)

checks = []


def check(condition, label):
    checks.append((bool(condition), label))


def close(actual, expected, tolerance=1.0e-12):
    return (actual is not None and
            all(abs(a - b) <= tolerance for a, b in zip(actual, expected)))


# CPlane rounding and untouched-output fixture matrix is owned by Rust
# native/pure_core/src/gridsnap.rs (`test_09_*`). Retain actual-host adapter
# routing, call counters, marshalling failures, and real-library stubs here.
TOP_ARGS = (
    (1.2, -2.6, 9.0), (0.0, 0.0, 0.0),
    (1.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, 1.0), 1.0,
)

lib = ctypes.CDLL(LIB)
check(lib.narwhal_pure_core_abi_version() == 1,
      "the freshly built release library exposes ABI 1")

native._reset_for_tests()
before = native._native_gridsnap_calls
adapter_result = native.grid_snap(*TOP_ARGS)
check(close(adapter_result, (1.0, -3.0, 0.0)) and
      native._native_gridsnap_calls == before + 1,
      "2-D production adapter routes through Rust and increments call counter")

before_3d = native._native_gridsnap3_calls
adapter_3d = native.grid_snap_3d(
    (11.2, -6.6, 5.6), (10.0, -4.0, 3.0),
    (1.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, 1.0), 1.0,
)
check(close(adapter_3d, (11.0, -7.0, 6.0)) and
      native._native_gridsnap3_calls == before_3d + 1,
      "3-D production adapter routes through Rust and increments call counter")

before = native._native_gridsnap_calls
before_3d = native._native_gridsnap3_calls
check(native.grid_snap(*TOP_ARGS[:5], 0.0) is None and
      native.grid_snap_3d(*TOP_ARGS[:5], 0.0) is None and
      native._native_gridsnap_calls == before and
      native._native_gridsnap3_calls == before_3d,
      "rejected adapter calls return None and never increment route counters")
check(native.grid_snap((1.0, 2.0), (0.0, 0.0, 0.0),
                       (1.0, 0.0, 0.0), (0.0, 1.0, 0.0),
                       (0.0, 0.0, 1.0), 1.0) is None,
      "malformed fixed arrays return None without an unsafe native call")

TMP = tempfile.mkdtemp(prefix="native_gridsnap_")


def compile_stub(name, body):
    source = os.path.join(TMP, name + ".c")
    output = os.path.join(TMP, name + ".so")
    with open(source, "w", encoding="utf-8") as handle:
        handle.write(body)
    subprocess.run(["cc", "-shared", "-fPIC", source, "-o", output], check=True)
    return output


old_lib = compile_stub(
    "old",
    "#include <stdint.h>\nuint32_t narwhal_pure_core_abi_version(void){return 1;}\n",
)
malformed_lib = compile_stub(
    "malformed",
    "#include <stdint.h>\n#include <math.h>\n"
    "uint32_t narwhal_pure_core_abi_version(void){return 1;}\n"
    "int32_t narwhal_pure_core_grid_snap(const double*a,const double*b,"
    "const double*c,const double*d,const double*e,double s,double*out){"
    "(void)a;(void)b;(void)c;(void)d;(void)e;(void)s;out[0]=NAN;out[1]=0;out[2]=0;return 0;}\n",
)
real_env = os.environ.get("NARWHAL_PURE_CORE")
try:
    os.environ["NARWHAL_PURE_CORE"] = os.path.join(TMP, "missing.so")
    native._reset_for_tests()
    check(native.grid_snap(*TOP_ARGS) is None,
          "missing library returns None with no Python geometry fallback")

    os.environ["NARWHAL_PURE_CORE"] = old_lib
    native._reset_for_tests()
    check(native._gridsnap_binding() is None and
          native._gridsnap3_binding() is None and
          native.grid_snap(*TOP_ARGS) is None and
          native.grid_snap_3d(*TOP_ARGS) is None,
          "ABI-1 library missing the additive symbols returns None")

    os.environ["NARWHAL_PURE_CORE"] = malformed_lib
    native._reset_for_tests()
    before = native._native_gridsnap_calls
    check(native.grid_snap(*TOP_ARGS) is None and
          native._native_gridsnap_calls == before,
          "malformed successful native output returns None and is not counted")
finally:
    if real_env is None:
        os.environ.pop("NARWHAL_PURE_CORE", None)
    else:
        os.environ["NARWHAL_PURE_CORE"] = real_env
    native._reset_for_tests()

for passed, label in checks:
    print("[%s] %s" % ("PASS" if passed else "FAIL", label))
failed = sum(not passed for passed, _label in checks)
print("\n%d/%d passed" % (len(checks) - failed, len(checks)))
raise SystemExit(1 if failed else 0)
