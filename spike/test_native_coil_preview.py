"""Required Rust coil-preview route, literal controls, and fail-closed checks."""
import importlib.util, os, sys, types
ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
os.environ.setdefault("NARWHAL_PURE_CORE", os.path.join(ROOT, "native", "pure_core", "target", "x86_64-unknown-linux-gnu", "release", "libnarwhal_pure_core.so"))
pkg = types.ModuleType("narwhal3d"); pkg.__path__ = [os.path.join(ROOT, "narwhal3d")]; sys.modules["narwhal3d"] = pkg
def load(n):
 s = importlib.util.spec_from_file_location("narwhal3d." + n, os.path.join(ROOT, "narwhal3d", n + ".py")); m = importlib.util.module_from_spec(s); sys.modules["narwhal3d." + n] = m; setattr(pkg, n, m); s.loader.exec_module(m); return m
cplane = load("cplane"); native = load("native_coil"); native_preview = load("native_preview"); preview = load("preview"); checks = []
def check(v, l): checks.append((bool(v), l))
def close(a, b, tol=1e-12): return all(abs(x - y) <= tol for x, y in zip(a, b))
class Cmd:
 def __init__(self, turns=1.0, pitch=1.0, mode="Turns", rev=False, flat=False, size="radius"):
  self._vertical = False; self._flat = flat; self._reverse_twist = rev; self._coil_mode = mode; self.size_mode = size; self.opt = {"Turns": turns, "Pitch": pitch}
check(not hasattr(preview, "NATIVE_COIL_PREVIEW_MIN_POINTS") and not hasattr(preview, "_coil_axis"), "crossover constant and Python _coil_axis are retired")
before = native_preview._native_coil_calls
rows = preview.segments("Helix", [(0, 0, 0), (0, 0, 4)], (2, 0, 0), cplane.WORLD_TOP, cmd=Cmd(turns=1.0))
check(native_preview._native_coil_calls == before + 1 and len(rows) == 2 and len(rows[1]) == 25 and close(rows[1][0], (2, 0, 0)) and close(rows[1][6], (0, 2, 1)) and close(rows[1][12], (-2, 0, 2)) and close(rows[1][24], (2, 0, 4)), "below-threshold Helix literal controls run through required native route")
rev = preview.segments("Helix", [(0, 0, 0), (0, 0, 4)], (2, 0, 0), cplane.WORLD_TOP, cmd=Cmd(turns=1.0, rev=True))
check(len(rev) == 2 and close(rev[1][6], (0, -2, 1)), "ReverseTwist flips index 6 through required native route")
flat = preview.segments("Spiral", [(0, 0, 0), (0, 0, 4), 2.0, 4.0], (2, 0, 4), cplane.WORLD_TOP, cmd=Cmd(turns=1.0, flat=True))
check(len(flat) == 2 and close(flat[1][12], (-3, 0, 0)) and close(flat[1][24], (4, 0, 0)), "flat spiral literal controls match through required native route")
pitched = preview.segments("Helix", [(0, 0, 0), (0, 0, 4)], (2, 0, 0), cplane.WORLD_TOP, cmd=Cmd(turns=10.0, pitch=2.0, mode="Pitch"))
check(len(pitched) == 2 and len(pitched[1]) == 49, "Pitch=2 on length=4 yields 2 turns (49 points)")
reverse = native.preview_points((0, 0, 0), (0, 0, 5), (1, 0, 0), 2, 2, 1, True, False, 17)
check(reverse is not None and reverse[1][1] < 0, "native preview_points preserves ReverseTwist winding")
saved_env, saved_cache = os.environ.get("NARWHAL_PURE_CORE"), native_preview._coil_cache
try:
 os.environ["NARWHAL_PURE_CORE"] = os.path.join(ROOT, "missing-coil-preview-lib")
 native_preview._coil_cache = None
 try: preview.preview_coil([(0, 0, 0), (0, 0, 4)], (2, 0, 0), cplane.WORLD_TOP, cmd=Cmd(turns=1.0)); raised = False
 except native_preview.NativePreviewError: raised = True
 check(raised, "missing native library raises NativePreviewError instead of Python fallback")
finally:
 if saved_env is not None: os.environ["NARWHAL_PURE_CORE"] = saved_env
 native_preview._coil_cache = saved_cache
for ok, label in checks: print(f"[{'PASS' if ok else 'FAIL'}] {label}")
f = sum(not x for x, _ in checks); print(f"\n{len(checks) - f}/{len(checks)} passed"); raise SystemExit(1 if f else 0)
