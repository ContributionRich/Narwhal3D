#!/usr/bin/env python3
"""Tests for the batch-native panel glyphs (narwhal3d/glyphs.py -> ui_core).

Each glyph is a triangle list that the Layers panel draws in one colour, so the state it
shows (eye open/closed, padlock locked/unlocked) must differ in SHAPE, and every glyph
must stay inside the box it was asked for or it would spill into the next column.
"""
import importlib.util
import math
import os
import statistics
import subprocess
import sys
import time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
spec = importlib.util.spec_from_file_location("glyphs", os.path.join(ROOT, "narwhal3d/glyphs.py"))
g = importlib.util.module_from_spec(spec)
spec.loader.exec_module(g)

checks = 0
failures = []


def check(cond, label):
    global checks
    checks += 1
    print(f"  {'ok  ' if cond else 'FAIL'} {label}")
    if not cond:
        failures.append(label)


def expect_raises(fn, exc_types, label):
    try:
        fn()
    except exc_types:
        check(True, label)
        return
    except Exception as exc:
        check(False, f"{label} (unexpected {type(exc).__name__}: {exc})")
        return
    check(False, f"{label} (did not raise)")


SIZE = 12.0
CX, CY = 100.0, 50.0
shapes = {
    "eye open": g.eye(CX, CY, SIZE, open_=True),
    "eye closed": g.eye(CX, CY, SIZE, open_=False),
    "lock locked": g.lock(CX, CY, SIZE, locked=True),
    "lock open": g.lock(CX, CY, SIZE, locked=False),
    "plus": g.plus(CX, CY, SIZE),
    "ellipsis": g.ellipsis(CX, CY, SIZE),
    "tick": g.tick(CX, CY, SIZE),
    "magnifier": g.magnifier(CX, CY, SIZE),
}
for name, tris in shapes.items():
    check(tris and len(tris) % 3 == 0, f"{name}: a non-empty TRIS list ({len(tris)} vertices)")
    x0, y0, x1, y1 = g.bounds(tris)
    slack = SIZE * 0.2
    check(x0 >= CX - SIZE / 2 - slack and x1 <= CX + SIZE / 2 + slack
          and y0 >= CY - SIZE / 2 - slack and y1 <= CY + SIZE / 2 + slack,
          f"{name}: stays inside its {SIZE:g} px box ({x0:.1f},{y0:.1f})-({x1:.1f},{y1:.1f})")
    check(abs((x0 + x1) / 2 - CX) < SIZE * 0.35 and abs((y0 + y1) / 2 - CY) < SIZE * 0.35,
          f"{name}: is centred where it was asked")

check(shapes["eye open"] != shapes["eye closed"], "an OFF layer's eye differs in shape from ON")
check(g.bounds(shapes["eye closed"])[3] - g.bounds(shapes["eye closed"])[1]
      > g.bounds(shapes["eye open"])[3] - g.bounds(shapes["eye open"])[1],
      "the closed eye is struck through (taller than the open one)")
check(shapes["lock locked"] != shapes["lock open"], "an unlocked padlock differs from a locked one")
check(g.bounds(shapes["lock open"])[2] > g.bounds(shapes["lock locked"])[2],
      "the unlocked shackle swings out to the right")
check(g.segment(0, 0, 0, 0, 2) == [], "a zero-length stroke draws nothing")
check(g.bounds([]) is None, "an empty glyph has no bounds")

# Batch-native API equivalence across all 11 glyph kinds and custom parameters.
poly_pts = [(0.0, 0.0), (10.0, 5.0), (15.0, -3.0)]
batch_specs = [
    ("disc", CX, CY, 6.5, 16),
    ("segment", 10.0, 20.0, 35.5, 42.25, 1.8),
    ("segment", 10.0, 20.0, 10.0, 20.0, 2.0),
    ("polyline", poly_pts, 1.5, False),
    ("polyline", poly_pts, 1.5, True),
    ("arc", CX, CY, 8.0, 0.2, 2.5, 1.5, 12),
    ("rect", 1.0, 2.0, 11.0, 22.0),
    ("eye", CX, CY, SIZE, True),
    ("eye", CX, CY, SIZE, False, 1.5),
    ("lock", CX, CY, SIZE, True),
    ("lock", CX, CY, SIZE, False, 1.2),
    ("plus", CX, CY, SIZE),
    ("ellipsis", CX, CY, SIZE),
    ("tick", CX, CY, SIZE),
    ("magnifier", CX, CY, SIZE),
]
expected_batch = [
    g.disc(CX, CY, 6.5, segments=16),
    g.segment(10.0, 20.0, 35.5, 42.25, 1.8),
    g.segment(10.0, 20.0, 10.0, 20.0, 2.0),
    g.polyline(poly_pts, 1.5, closed=False),
    g.polyline(poly_pts, 1.5, closed=True),
    g.arc(CX, CY, 8.0, 0.2, 2.5, 1.5, segments=12),
    g.rect(1.0, 2.0, 11.0, 22.0),
    g.eye(CX, CY, SIZE, open_=True),
    g.eye(CX, CY, SIZE, open_=False, width=1.5),
    g.lock(CX, CY, SIZE, locked=True),
    g.lock(CX, CY, SIZE, locked=False, width=1.2),
    g.plus(CX, CY, SIZE),
    g.ellipsis(CX, CY, SIZE),
    g.tick(CX, CY, SIZE),
    g.magnifier(CX, CY, SIZE),
]
actual_batch = g.batch(batch_specs)
check(actual_batch == expected_batch, "batch() matches individual native calls across all 11 kinds")

grouped = g.batch_groups([batch_specs[:4], [], batch_specs[4:]])
check(len(grouped) == 3
      and grouped[0] == [v for sub in expected_batch[:4] for v in sub]
      and grouped[1] == []
      and grouped[2] == [v for sub in expected_batch[4:] for v in sub],
      "batch_groups() concatenates per-colour groups in one call and preserves empty groups")
check(g.batch([]) == [] and g.batch_groups([]) == [] and g.batch_groups([[], []]) == [[], []],
      "empty batches return empty lists")

check(len(g.batch_groups([] for _ in range(g.MAX_SPECS))) == g.MAX_SPECS,
      "empty groups admitted at the transport group limit")
expect_raises(lambda: g.batch_groups([] for _ in range(g.MAX_SPECS + 1)),
              ValueError, "oversized empty-group generator refused incrementally")

# Physical-pixel scaling preserves crisp proportional bounds across DPI scales.
scaled_widths = []
for scale in (1.0, 1.5, 2.0):
    px_size = SIZE * scale
    tris = g.eye(CX, CY, px_size, open_=True)
    x0, y0, x1, y1 = g.bounds(tris)
    scaled_widths.append(x1 - x0)
check(scaled_widths[0] < scaled_widths[1] < scaled_widths[2]
      and math.isclose(scaled_widths[2] / scaled_widths[0], 2.0, rel_tol=0.05),
      "physical-pixel scaling scales glyph bounds proportionally")

# Mutating a returned list must not corrupt the warm cache.
plus_copy = g.plus(CX, CY, SIZE)
plus_copy.clear()
check(len(g.plus(CX, CY, SIZE)) == 12, "cache returns isolated mutable lists")

# Refusal and bound checks (no silent fallback or partial state).
expect_raises(lambda: g.plus(float("nan"), 0.0, 12.0), RuntimeError, "NaN coordinate refused")
expect_raises(lambda: g.plus(0.0, 0.0, -1.0), RuntimeError, "negative size refused")
expect_raises(lambda: g.segment(0.0, 0.0, 10.0, 0.0, -2.0), RuntimeError, "negative width refused")
expect_raises(lambda: g.disc(0.0, 0.0, -1.0), RuntimeError, "negative radius refused")
_ = g.disc(0.0, 0.0, 10.0, 16)
expect_raises(lambda: g.disc(0.0, 0.0, 10.0, 16.0), TypeError,
              "float segments refused even when integer entry is cached")
expect_raises(lambda: g.disc(0.0, 0.0, 10.0, 1 << 32), OverflowError,
              "segment count above uint32 max refused")
expect_raises(lambda: g.batch([("unknown", 0.0)]), ValueError, "unknown glyph kind refused")
expect_raises(lambda: g.batch([("eye", 0.0, 0.0, 12.0, True)] * 400), OverflowError,
              "oversized vertex batch refused")
expect_raises(lambda: g.batch(("rect", 0.0, 0.0, 1.0, 1.0) for _ in range(g.MAX_SPECS + 10)),
              ValueError, "oversized spec generator refused incrementally")
expect_raises(lambda: g.polyline(((float(i), 0.0) for i in range(g.MAX_POINTS + 10)), 1.0),
              ValueError, "oversized point generator refused incrementally")
expect_raises(lambda: g.bounds([(float("inf"), 0.0)]), RuntimeError, "non-finite bounds vertex refused")

# Resize/retry path: 200 discs (9600 vertices > initial 8192 scratch) matches smaller batches.
g.clear_cache()
many_discs = [("disc", float(i), 0.0, 5.0, 16) for i in range(200)]
got_many = g.batch(many_discs)
expected_many = g.batch(many_discs[:100]) + g.batch(many_discs[100:])
check(got_many == expected_many and sum(len(x) for x in got_many) == 9600,
      "batch resize/retry matches smaller batches past initial scratch capacity")

# Fail-closed check: missing/invalid native library must raise RuntimeError (zero Python fallback).
missing_env = dict(os.environ, NARWHAL_UI_CORE_LIBRARY=os.path.join(ROOT, "nonexistent_ui_core.lib"))
probe_code = (
    "import importlib.util, os, sys; "
    "spec = importlib.util.spec_from_file_location('glyphs', sys.argv[1]); "
    "m = importlib.util.module_from_spec(spec); spec.loader.exec_module(m); "
    "m.plus(0.0, 0.0, 12.0)"
)
fail_closed = subprocess.run(
    [sys.executable, "-B", "-c", probe_code, os.path.join(ROOT, "narwhal3d/glyphs.py")],
    env=missing_env, capture_output=True, text=True, timeout=15,
)
check(fail_closed.returncode != 0 and "RuntimeError" in fail_closed.stderr,
      "missing native library fails closed with RuntimeError (no Python fallback)")

if "--benchmark" in sys.argv:
    def _bench_uncached(fn, iters=100):
        g.clear_cache()
        t0 = time.perf_counter_ns()
        fn()
        cold = (time.perf_counter_ns() - t0) / 1000.0
        ts = []
        for _ in range(iters):
            g.clear_cache()
            a = time.perf_counter_ns()
            fn()
            ts.append((time.perf_counter_ns() - a) / 1000.0)
        ts.sort()
        return cold, statistics.median(ts), ts[int(0.95 * len(ts))]

    def _bench_warm(fn, iters=200):
        fn()
        ts = []
        for _ in range(iters):
            a = time.perf_counter_ns()
            fn()
            ts.append((time.perf_counter_ns() - a) / 1000.0)
        ts.sort()
        return statistics.median(ts), ts[int(0.95 * len(ts))]

    panel_groups = [
        [("plus", 200.0, 380.0, 10.2), ("ellipsis", 230.0, 380.0, 12.0)],
        [("magnifier", 95.0, 350.0, 10.8), ("eye", 230.0, 320.0, 12.0), ("lock", 250.0, 320.0, 10.8)],
        [("tick", 200.0, 300.0, 9.6)] + [("eye", 230.0, 300.0 - i * 26.0, 12.0, True) for i in range(0, 20, 2)],
        [("eye", 230.0, 300.0 - i * 26.0, 12.0, False) for i in range(1, 20, 2)],
        [("ellipsis", 270.0, 300.0 - i * 26.0, 10.8) for i in range(20)],
    ]
    c_u, p50_u, p95_u = _bench_uncached(lambda: g.batch_groups(panel_groups))
    p50_w, p95_w = _bench_warm(lambda: g.batch_groups(panel_groups))
    print(f"BENCHMARK panel_20_rows uncached_cold={c_u:.2f}us uncached_p50={p50_u:.2f}us warm_p50={p50_w:.2f}us")

print(f"\n{checks - len(failures)}/{checks} checks passed")
if failures:
    print("FAILED:", *failures, sep="\n  ")
    sys.exit(1)
