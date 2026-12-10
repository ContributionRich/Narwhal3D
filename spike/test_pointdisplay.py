"""Focused verification for Rust-backed point-object and control-point display geometry (#383).

Exercises ``narwhal3d.pointdisplay`` against the compiled ``narwhal_pure_core``
library:
- Hand-derived square, circle, crosshair, X, dashed-polyline, and dash-phase expectations
- Frozen Python-twin parity fixture (``native/pure_core/tests/fixtures/pointdisplay_golden.json``)
- Control-polygon run splitting, Gumball ride transforms, and bulk marker/polygon batch packing
- 200,000 control-point single-call packing benchmark
- Fail-closed ``PointDisplayCoreUnavailable`` refusal when the native library is missing
"""
from __future__ import annotations

import array
import json
import math
import os
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from narwhal3d import pointdisplay as pd

FIXTURE_PATH = ROOT / "native" / "pure_core" / "tests" / "fixtures" / "pointdisplay_golden.json"
EPS = 1e-12


def _assert_pts_close(actual, expected, label: str) -> None:
    assert len(actual) == len(expected), f"{label}: len {len(actual)} != {len(expected)}"
    for i, (a, e) in enumerate(zip(actual, expected)):
        assert abs(a[0] - e[0]) <= EPS and abs(a[1] - e[1]) <= EPS, (
            f"{label}[{i}]: actual={a!r}, expected={e!r}"
        )


def test_hand_derived_square_and_circle_dpi_1_and_2() -> None:
    # Square at (10, 20), DPI 1.0 (size=7.0 => h=3.5)
    fill, outline = pd.marker(pd.CONTROL_POINT, 10.0, 20.0, 7.0)
    assert len(fill) == 12
    assert len(outline) == 8
    corners = [(6.5, 16.5), (13.5, 16.5), (13.5, 23.5), (6.5, 23.5)]
    _assert_pts_close(
        outline,
        [corners[0], corners[1], corners[1], corners[2],
         corners[2], corners[3], corners[3], corners[0]],
        "square_dpi1_outline",
    )
    assert pd.fill_is_white(pd.CONTROL_POINT) is True
    assert pd.fill_is_white(pd.SIMPLE) is False

    # Circle at (0, 0), DPI 2.0 (size=14.0 => h=7.0, 12 segments)
    cfill, coutline = pd.marker(pd.ROUND_CONTROL_POINT, 0.0, 0.0, 14.0)
    assert len(cfill) == 36
    assert len(coutline) == 24
    expected_ring = [
        (math.cos(2.0 * math.pi * i / 12.0) * 7.0, math.sin(2.0 * math.pi * i / 12.0) * 7.0)
        for i in range(12)
    ]
    _assert_pts_close([coutline[2 * i] for i in range(12)], expected_ring, "circle_dpi2_ring")

    # ActivePoint crosshairs at DPI 2.0 (reach = 7.0 * 2.0 = 14.0)
    _, aoutline = pd.marker(pd.ACTIVE_POINT, 5.0, -3.0, 14.0)
    assert len(aoutline) == 12
    _assert_pts_close(
        aoutline[8:12],
        [(-9.0, -3.0), (19.0, -3.0), (5.0, -17.0), (5.0, 11.0)],
        "active_crosshair_dpi2",
    )

    # X shape and zero size
    xfill, xout = pd.marker(pd.X_SHAPE, 2.0, 4.0, 6.0)
    assert xfill == []
    _assert_pts_close(xout, [(-1.0, 1.0), (5.0, 7.0), (-1.0, 7.0), (5.0, 1.0)], "x_shape")
    assert pd.marker(pd.SIMPLE, 0.0, 0.0, 0.0) == ([], [])


def test_frozen_parity_fixture() -> None:
    fixture = json.loads(FIXTURE_PATH.read_text(encoding="utf-8"))
    assert "provenance" in fixture and fixture["provenance"].get("commit")

    for dpi_key, size in (("dpi_1_0", 7.0), ("dpi_2_0", 14.0)):
        for style, expected in fixture["markers"][dpi_key].items():
            fill, outline = pd.marker(style, 100.5, 200.25, size)
            _assert_pts_close(fill, expected["fill"], f"{dpi_key}.{style}.fill")
            _assert_pts_close(outline, expected["outline"], f"{dpi_key}.{style}.outline")
            assert pd.fill_is_white(style) is expected["fill_is_white"]
            assert pd.is_round(style) is expected["is_round"]
            assert pd.has_white_center(style) is expected["has_white_center"]
            assert pd.has_crosshair(style) is expected["has_crosshair"]

        for style, expected in fixture["templates"][dpi_key].items():
            offs, tris, lines = pd.marker_template(style, size)
            _assert_pts_close(offs, expected["offsets"], f"{dpi_key}.{style}.tpl_offsets")
            assert [list(t) for t in tris] == expected["tris"], f"{dpi_key}.{style}.tpl_tris"
            assert [list(l) for l in lines] == expected["lines"], f"{dpi_key}.{style}.tpl_lines"

    for case in fixture["dashed_polylines"]:
        pts = [None if p is None else (p[0], p[1]) for p in case["points"]]
        segs = pd.dashed_polyline(pts, case["dash_px"], case["gap_px"])
        _assert_pts_close(segs, case["segments"], f"dashed.{case['name']}")


def test_dash_phases_and_polygon_runs_and_ride() -> None:
    xy = [(0.0, 0.0), (5.0, 0.0), (0.0, 0.0), (10.0, 0.0), (13.0, 4.0), (0.0, 0.0), (0.0, 10.0)]
    valid = [True, True, False, True, True, True, True]
    first = [True, False, False, False, False, True, False]
    seg, a0, a1 = pd.dash_phases(xy, valid, first, 8.0)
    assert list(seg) == [0, 3, 5]
    assert abs(float(a0[0]) - 0.0) <= EPS and abs(float(a1[0]) - 5.0) <= EPS
    assert abs(float(a0[1]) - 5.0) <= EPS and abs(float(a1[1]) - 10.0) <= EPS
    assert abs(float(a0[2]) - 0.0) <= EPS and abs(float(a1[2]) - 10.0) <= EPS

    runs = pd.split_polygon_runs(5, False, [(1, 2)])
    assert runs == [(0, 2), (2, 3)]
    runs_closed = pd.split_polygon_runs(5, True, [(3, 0)])
    assert runs_closed == [(0, 4)]

    mat = [
        [1.0, 0.0, 0.0, 10.0],
        [0.0, 1.0, 0.0, 20.0],
        [0.0, 0.0, 1.0, 30.0],
        [0.0, 0.0, 0.0, 1.0],
    ]
    moved = pd.apply_ride([(1.0, 2.0, 3.0), (4.0, 5.0, 6.0)], [True, False], mat)
    assert abs(float(moved[0][0]) - 11.0) <= EPS
    assert abs(float(moved[0][1]) - 22.0) <= EPS
    assert abs(float(moved[0][2]) - 33.0) <= EPS
    assert abs(float(moved[1][0]) - 4.0) <= EPS


def test_pack_polygon_batch_and_200k_markers() -> None:
    ident = [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]
    packed_poly = pd.pack_polygon_batch(
        [(0.0, 0.0, 0.0), (0.1, 0.0, 0.0), (0.1, 0.2, 0.0)],
        [True, False, False],
        ident,
        200.0,
        100.0,
        8.0,
    )
    assert packed_poly is not None
    p_pos, p_ofs, p_arc = packed_poly
    assert len(p_arc) == 4
    assert abs(float(p_arc[0]) - 0.0) <= 1e-5
    assert abs(float(p_arc[1]) - 10.0) <= 1e-5
    assert abs(float(p_arc[2]) - 2.0) <= 1e-5
    assert abs(float(p_arc[3]) - 12.0) <= 1e-5

    # Large-document path: 200k control points packed in one Rust call
    n = 200_000
    xyz_buf = array.array("d", [0.0]) * (3 * n)
    for i in range(n):
        xyz_buf[3 * i] = i * 0.1
        xyz_buf[3 * i + 1] = (i % 1000) * 0.2
    t0 = time.perf_counter()
    packed = pd.pack_marker_batch(xyz_buf, pd.CONTROL_POINT_STYLE, 7.0, (0.0, 0.1, 0.5, 1.0))
    elapsed_ms = (time.perf_counter() - t0) * 1000.0
    assert packed is not None
    pos, ofs, arc, tri, lin, fill_rgba, line_rgba = packed
    assert len(arc) == n * 5
    assert len(tri) == n * 12 if isinstance(tri, array.array) else tri.size == n * 12
    assert len(lin) == n * 8 if isinstance(lin, array.array) else lin.size == n * 8
    assert tuple(round(v, 3) for v in fill_rgba) == (1.0, 1.0, 1.0, 1.0)
    assert tuple(round(v, 3) for v in line_rgba) == (0.0, 0.1, 0.5, 1.0)
    print(f"AFTER Rust pack_marker_batch 200k points: {elapsed_ms:.1f} ms")


def test_missing_library_fails_closed() -> None:
    prev = os.environ.get("NARWHAL_PURE_CORE")
    try:
        os.environ["NARWHAL_PURE_CORE"] = str(ROOT / "nonexistent_narwhal_pure_core.dll")
        pd._reset_for_tests()
        try:
            pd.marker(pd.CONTROL_POINT, 0.0, 0.0, 7.0)
        except pd.PointDisplayCoreUnavailable:
            pass
        else:
            raise AssertionError("Expected PointDisplayCoreUnavailable when library is missing")
    finally:
        if prev is None:
            os.environ.pop("NARWHAL_PURE_CORE", None)
        else:
            os.environ["NARWHAL_PURE_CORE"] = prev
        pd._reset_for_tests()


def main() -> None:
    tests = [
        test_hand_derived_square_and_circle_dpi_1_and_2,
        test_frozen_parity_fixture,
        test_dash_phases_and_polygon_runs_and_ride,
        test_pack_polygon_batch_and_200k_markers,
        test_missing_library_fails_closed,
    ]
    for fn in tests:
        fn()
        print(f"PASS {fn.__name__}")
    print(f"ALL {len(tests)} POINTDISPLAY TESTS PASSED")


if __name__ == "__main__":
    main()
