"""Direct tests for the required Rust print2d adapter (`narwhal3d.native_print2d`).

Verifies exact non-rational degree elevation, rational Hermite circle
approximation within PAGE_TOL_MM (0.001 mm), view projection, mm/inch page
layout, style/visibility resolution, refusal of perspective/invalid paper sizes,
named error when the native library is missing (no Python fallback), and
retirement of superseded Python computation helpers from `narwhal3d/print2d.py`.
"""
import ast
import math
import os
import sys
from dataclasses import dataclass

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, ROOT)

from narwhal3d import native_print2d as np2  # noqa: E402

PAGE_TOL_MM = 0.001
results = []


def check(ok, label, detail=""):
    results.append((bool(ok), label, detail))


@dataclass
class _View:
    xaxis: tuple
    yaxis: tuple
    center: tuple
    width: float
    height: float
    perspective: bool = False


@dataclass
class _Setup:
    size: str = "Letter"
    orientation: str = "Landscape"
    area: str = "Viewport"
    scale: object = "Fit"
    color: str = "PrintColor"
    margin_mm: float = 0.0
    default_width_mm: float = 0.13
    custom_mm: tuple = (210.0, 297.0)


def _circle_xyzw(r):
    w = math.sqrt(0.5)
    rw = r * w
    return [
        r, 0.0, 0.0, 1.0,
        rw, rw, 0.0, w,
        0.0, r, 0.0, 1.0,
        -rw, rw, 0.0, w,
        -r, 0.0, 0.0, 1.0,
        -rw, -rw, 0.0, w,
        0.0, -r, 0.0, 1.0,
        rw, -rw, 0.0, w,
        r, 0.0, 0.0, 1.0,
    ]


def _cubic_at(c, t):
    s = 1.0 - t
    return tuple(
        s * s * s * a + 3 * s * s * t * b + 3 * s * t * t * cc + t * t * t * d
        for a, b, cc, d in zip(*c)
    )


def _ensure_library():
    if os.environ.get("NARWHAL_PURE_CORE"):
        return
    name = ("narwhal_pure_core.dll" if sys.platform == "win32" else
            "libnarwhal_pure_core.dylib" if sys.platform == "darwin" else
            "libnarwhal_pure_core.so")
    for cand in (
        os.path.join(ROOT, "narwhal3d", "native", name),
        os.path.join(ROOT, "native", "pure_core", "target", "release", name),
        os.path.join(ROOT, "native", "pure_core", "target", "debug", name),
    ):
        if os.path.isfile(cand):
            os.environ["NARWHAL_PURE_CORE"] = cand
            return


def run():
    _ensure_library()
    saved_env = os.environ.get("NARWHAL_PURE_CORE")

    # 1. Missing library raises NativePrint2dError (no Python fallback)
    try:
        np2._reset_for_tests()
        os.environ["NARWHAL_PURE_CORE"] = os.path.join(ROOT, "nonexistent_pure_core.dll")
        raised_missing = False
        try:
            np2.page_size("Letter", True, 210.0, 297.0)
        except np2.NativePrint2dError:
            raised_missing = True
        check(raised_missing, "missing native library raises NativePrint2dError")

        np2._reset_for_tests()
        os.environ["NARWHAL_PURE_CORE"] = ""
        raised_empty = False
        try:
            np2.page_size("Letter", True, 210.0, 297.0)
        except np2.NativePrint2dError:
            raised_empty = True
        check(raised_empty, "empty NARWHAL_PURE_CORE raises NativePrint2dError")
    finally:
        np2._reset_for_tests()
        if saved_env is None:
            os.environ.pop("NARWHAL_PURE_CORE", None)
        else:
            os.environ["NARWHAL_PURE_CORE"] = saved_env

    # 2. Cubic NURBS -> identical Bezier control points (exact)
    cubic_in = [
        1.25, -2.5, 0.75, 1.0,
        3.5, 4.0, -1.0, 1.0,
        7.0, -1.5, 2.25, 1.0,
        10.0, 3.0, 0.5, 1.0,
    ]
    cubics = np2.curve_cubics(3, cubic_in, PAGE_TOL_MM)
    want_cubic = ((1.25, -2.5, 0.75), (3.5, 4.0, -1.0), (7.0, -1.5, 2.25), (10.0, 3.0, 0.5))
    check(len(cubics) == 1 and cubics[0] == want_cubic,
          "cubic NURBS converts to identical Bezier control points", f"got {cubics}")

    # 3. Quadratic -> exact degree elevation
    quad_in = [0.0, 0.0, 0.0, 1.0, 3.0, 9.0, 6.0, 1.0, 12.0, 0.0, 3.0, 1.0]
    q_cubics = np2.curve_cubics(2, quad_in, PAGE_TOL_MM)
    want_q = ((0.0, 0.0, 0.0), (2.0, 6.0, 4.0), (6.0, 6.0, 5.0), (12.0, 0.0, 3.0))
    q_err = max(abs(a - b) for pt_a, pt_b in zip(q_cubics[0], want_q) for a, b in zip(pt_a, pt_b))
    check(len(q_cubics) == 1 and q_err < 1e-14,
          "quadratic Bezier is degree-elevated exactly", f"err={q_err}, got={q_cubics}")

    # 4. Full circle (r=20) within PAGE_TOL_MM, exact endpoints & orthogonal tangents
    r = 20.0
    circ_cubics = np2.curve_cubics(2, _circle_xyzw(r), PAGE_TOL_MM)
    worst = 0.0
    endpoints_ok = True
    tangents_ok = True
    for c in circ_cubics:
        if abs(math.hypot(c[0][0], c[0][1]) - r) > 1e-12 or abs(math.hypot(c[3][0], c[3][1]) - r) > 1e-12:
            endpoints_ok = False
        t0 = (c[1][0] - c[0][0], c[1][1] - c[0][1])
        t1 = (c[3][0] - c[2][0], c[3][1] - c[2][1])
        if abs(c[0][0] * t0[0] + c[0][1] * t0[1]) > 1e-11 or abs(c[3][0] * t1[0] + c[3][1] * t1[1]) > 1e-11:
            tangents_ok = False
        for k in range(101):
            p = _cubic_at(c, k / 100.0)
            worst = max(worst, abs(math.hypot(p[0], p[1]) - r))
    check(len(circ_cubics) >= 8 and endpoints_ok and tangents_ok and worst <= PAGE_TOL_MM,
          "full circle cubics stay within PAGE_TOL_MM with exact endpoints and tangents",
          f"n={len(circ_cubics)}, worst={worst:.6e}, ep={endpoints_ok}, tan={tangents_ok}")

    # 5. Page sizes and refusals
    check(np2.page_size("Letter", True, 210.0, 297.0) == (279.4, 215.9), "Letter Landscape")
    check(np2.page_size("A4", False, 210.0, 297.0) == (210.0, 297.0), "A4 Portrait")
    check(np2.page_size("Custom", True, 300.0, 123.5) == (300.0, 123.5), "Custom size exact")
    bad_size = False
    try:
        np2.page_size("Foolscap", True, 210.0, 297.0)
    except ValueError:
        bad_size = True
    check(bad_size, "unknown paper size raises ValueError")

    # 6. Page layout: mm and inch paper + perspective refusal
    top = _View((1.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, 0.0), 200.0, 150.0)
    line_pts = [0.0, 0.0, 0.0, 1.0, 2.0, 0.0, 0.0, 1.0]
    pw, ph, scale, punit, segs, bez = np2.layout_page(
        top, _Setup(size="Letter", orientation="Landscape", scale=1.0),
        "Inches", [1], [2], line_pts,
    )
    dx = bez[0][3][0] - bez[0][0][0]
    check((pw, ph) == (279.4, 215.9) and abs(scale - 25.4) < 1e-12
          and punit == "Inches" and segs == [1] and abs(dx - 50.8) < 1e-12,
          "inch paper 1:1 layout scales 2 in to 50.8 mm on Letter Landscape",
          f"pw={pw}, ph={ph}, scale={scale}, punit={punit}, dx={dx}")

    persp = _View((1.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, 0.0), 200.0, 150.0, perspective=True)
    persp_refused = False
    try:
        np2.layout_page(persp, _Setup(), "Millimeters", [], [], [])
    except ValueError as exc:
        persp_refused = "PERSPECTIVE" in str(exc)
    check(persp_refused, "perspective view is refused by name")

    # 7. Object resolution (visibility, widths, colors)
    printable, widths, rgbs = np2.resolve_objects(
        "PrintColor", 0.13,
        [1, 1, 1, 0, 1, 1],
        [1, 1, 1, 0, 0, 0, 0, 2, 0],
        [0.50, 0.0, 0.0, 0.0, 0.0, -1.0],
        [10, 20, 30, 255, 0, 0, 1, 2, 3, 4, 5, 6,
         0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
         0, 0, 0, 0, 0, 0, 0, 255, 0, 0, 0, 0],
    )
    check(printable == [True, False, False] and abs(widths[0] - 0.50) < 1e-12
          and rgbs[0] == (1.0, 0.0, 0.0),
          "resolve_objects filters hidden/No-Print objects and resolves width + PrintColor",
          f"p={printable}, w={widths}, rgb={rgbs}")

    # 8. Retired Python helpers are deleted from narwhal3d/print2d.py
    tree = ast.parse(open(os.path.join(ROOT, "narwhal3d", "print2d.py"), encoding="utf-8").read())
    defs = {n.name for n in ast.walk(tree) if isinstance(n, ast.FunctionDef)}
    retired = {"_spans", "_lerp", "_elevate", "_homog", "_casteljau",
               "_eval", "_euclid", "_hermite", "_cubic_at", "_fit"}
    remaining = sorted(retired & defs)
    check(not remaining, "retired Python curve-conversion helpers are absent from print2d.py",
          f"remaining={remaining}")


run()
failed = [r for r in results if not r[0]]
for ok, label, detail in results:
    print(f"  {'PASS' if ok else 'FAIL'}  {label}" + (f"  -- {detail}" if not ok else ""))
print(f"\n{len(results) - len(failed)}/{len(results)} native print2d checks passed")
if failed:
    raise SystemExit(1)
