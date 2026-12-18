"""Focused ABI, fail-closed, and draw/hit-identity tests for the view cube (#1097)."""
from __future__ import annotations

import importlib.util
import os
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]


def _load(name: str, rel_path: str):
    spec = importlib.util.spec_from_file_location(name, ROOT / rel_path)
    assert spec is not None and spec.loader is not None
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


vcube = _load("narwhal_native_view_cube_test", "narwhal3d/native_view_cube.py")

VIEW_TOP = (1.0, 0.0, 0.0, 0.0)
VIEW_FRONT = (0.7071, 0.7071, 0.0, 0.0)
VIEW_RIGHT = (0.5, 0.5, 0.5, 0.5)

results = []


def check(name):
    def deco(fn):
        try:
            fn()
            results.append((name, "PASS", ""))
        except Exception as exc:  # noqa: BLE001
            results.append((name, "FAIL", repr(exc)))
    return deco


def _close(a, b, tol=1e-3):
    return all(abs(x - y) <= tol for x, y in zip(a, b)) or all(
        abs(x + y) <= tol for x, y in zip(a, b))


def _box_contains(polygon, box):
    x0, y0, size = box
    return all(x0 - 1e-9 <= p[0] <= x0 + size + 1e-9
               and y0 - 1e-9 <= p[1] <= y0 + size + 1e-9 for p in polygon)


@check("library binds view cube ABI 1")
def _():
    assert vcube.library().narwhal_ui_view_cube_abi() == 1
    assert vcube.FACE_NAMES == ("RIGHT", "LEFT", "BACK", "FRONT", "TOP", "BOTTOM")


@check("missing NARWHAL_UI_CORE_LIBRARY fails closed with no Python fallback")
def _():
    env = dict(os.environ)
    env["NARWHAL_UI_CORE_LIBRARY"] = str(ROOT / "nonexistent_ui_core_lib.dll")
    code = (
        "import importlib.util, sys; "
        f"spec = importlib.util.spec_from_file_location('vc', {str(ROOT / 'narwhal3d/native_view_cube.py')!r}); "
        "mod = importlib.util.module_from_spec(spec); "
        "spec.loader.exec_module(mod); "
        "mod.layout((1.0, 0.0, 0.0, 0.0), 0.0, 0.0, 64.0)"
    )
    proc = subprocess.run([sys.executable, "-B", "-c", code], env=env,
                          capture_output=True, text=True)
    assert proc.returncode != 0, "expected fail-closed error when UI core library is missing"


@check("layout projects all six faces inside the box, three visible in perspective")
def _():
    box = (10.0, 20.0, 100.0)
    faces = vcube.layout((0.836518, 0.482962, 0.129406, 0.224139), *box)
    assert len(faces) == 6
    assert [f["face"] for f in faces] == list(range(6))
    assert sum(1 for f in faces if f["visible"]) == 3
    for face in faces:
        assert _box_contains(face["polygon"], box), face


@check("axis views hit their face centre with the native axis code")
def _():
    for quat, name, label in (
        (VIEW_TOP, "TOP", 4),
        (VIEW_FRONT, "FRONT", 3),
        (VIEW_RIGHT, "RIGHT", 0),
    ):
        box = (0.0, 0.0, 80.0)
        hit = vcube.hit(quat, *box, 40.0, 40.0)
        assert hit is not None
        assert vcube.FACE_NAMES[hit["face"]] == name, hit
        assert (hit["cell_u"], hit["cell_v"]) == (1, 1), hit
        assert hit["axis"] == label + 1, hit
        assert _close(hit["quat"], quat), (hit["quat"], quat)


@check("edge and corner cells return an intermediate view, not an axis")
def _():
    box = (0.0, 0.0, 90.0)
    faces = {f["face"]: f for f in vcube.layout(VIEW_TOP, *box)}
    top = faces[vcube.FACE_TOP]
    p0, p1, _p2, p3 = top["polygon"]
    for cu, cv in ((0, 0), (2, 2), (0, 1), (1, 2)):
        u, v = (cu + 0.5) / 3.0, (cv + 0.5) / 3.0
        point = (p0[0] + u * (p1[0] - p0[0]) + v * (p3[0] - p0[0]),
                 p0[1] + u * (p1[1] - p0[1]) + v * (p3[1] - p0[1]))
        hit = vcube.hit(VIEW_TOP, *box, *point)
        assert hit is not None
        assert (hit["cell_u"], hit["cell_v"]) == (cu, cv), (hit, cu, cv)
        assert hit["axis"] == vcube.AXIS_NONE, hit
        assert not _close(hit["quat"], VIEW_TOP), hit
        # The highlight cell is the cell that was hit, inside its face.
        assert _box_contains(hit["polygon"], box)
        assert all(abs(q) <= 1.0 + 1e-9 for q in hit["quat"])


@check("hit misses outside the cube, and hover cell equals the face parameter")
def _():
    box = (0.0, 0.0, 50.0)
    assert vcube.hit(VIEW_TOP, *box, 100.0, 100.0) is None
    assert vcube.hit(VIEW_TOP, *box, -1.0, 25.0) is None
    hit = vcube.hit(VIEW_TOP, *box, 25.0, 25.0)
    assert hit is not None and hit["face"] == vcube.FACE_TOP
    xs = [p[0] for p in hit["polygon"]]
    ys = [p[1] for p in hit["polygon"]]
    assert min(xs) <= 25.0 <= max(xs) and min(ys) <= 25.0 <= max(ys)


@check("invalid inputs raise instead of guessing")
def _():
    for bad in (
        lambda: vcube.layout((float("nan"), 0.0, 0.0, 0.0), 0.0, 0.0, 64.0),
        lambda: vcube.layout(VIEW_TOP, 0.0, 0.0, 0.0),
        lambda: vcube.layout(VIEW_TOP, 0.0, 0.0, float("inf")),
        lambda: vcube.hit(VIEW_TOP, 0.0, 0.0, 64.0, float("nan"), 0.0),
        lambda: vcube.layout((0.0, 0.0, 0.0, 0.0), 0.0, 0.0, 64.0),
    ):
        try:
            bad()
        except (ValueError, RuntimeError):
            pass
        else:
            raise AssertionError("invalid input was accepted")


@check("layout is deterministic and independent of the previous call")
def _():
    a = vcube.layout(VIEW_FRONT, 0.0, 0.0, 64.0)
    vcube.layout((0.2, 0.9, 0.1, 0.3), 5.0, 7.0, 32.0)
    b = vcube.layout(VIEW_FRONT, 0.0, 0.0, 64.0)
    assert a == b


print(f"\n{'=' * 58}")
print(" Rust UI-core view cube tests")
print(f"{'=' * 58}")
width = max(len(n) for n, _, _ in results)
for name, status, detail in results:
    mark = "OK " if status == "PASS" else "FAIL"
    print(f" [{mark}] {name.ljust(width)}  {detail}")
fails = [r for r in results if r[1] != "PASS"]
print(f"\n {len(results) - len(fails)}/{len(results)} passed")
sys.exit(1 if fails else 0)
