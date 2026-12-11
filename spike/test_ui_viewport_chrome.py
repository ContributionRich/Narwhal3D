"""Focused ABI, draw/hit-identity, and fail-closed tests for viewport chrome (#369)."""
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


vchrome = _load("narwhal_native_viewport_chrome_test", "narwhal3d/native_viewport_chrome.py")

results = []


def check(name):
    def deco(fn):
        try:
            fn()
            results.append((name, "PASS", ""))
        except Exception as exc:  # noqa: BLE001
            results.append((name, "FAIL", repr(exc)))
    return deco


@check("library binds viewport chrome ABI 1")
def _():
    lib = vchrome.library()
    assert lib.narwhal_ui_viewport_chrome_abi() == 1


@check("missing NARWHAL_UI_CORE_LIBRARY fails closed with no Python fallback")
def _():
    env = dict(os.environ)
    env["NARWHAL_UI_CORE_LIBRARY"] = str(ROOT / "nonexistent_ui_core_lib.dll")
    code = (
        "import importlib.util, sys; "
        f"spec = importlib.util.spec_from_file_location('vc', {str(ROOT / 'narwhal3d/native_viewport_chrome.py')!r}); "
        "mod = importlib.util.module_from_spec(spec); "
        "spec.loader.exec_module(mod); "
        "mod.compute_title_rect(60, 12, 400, 16, 10, 6)"
    )
    proc = subprocess.run([sys.executable, "-B", "-c", code], env=env, capture_output=True, text=True)
    assert proc.returncode != 0, "expected fail-closed error when UI core library is missing"


@check("fixture grid: draw/hit identity across pane sizes and DPI scales")
def _():
    layout = vchrome.ViewportChromeLayout()
    try:
        prev_rev = 0
        for w, h in ((320.0, 200.0), (640.0, 400.0), (1280.0, 720.0), (1920.0, 1080.0)):
            for dpi in (1.0, 1.25, 1.5, 2.0):
                lp, px, py = 16.0 * dpi, 10.0 * dpi, 6.0 * dpi
                tw, th = 72.0 * dpi, 13.0 * dpi
                aw, ahalf, ah = 20.0 * dpi, 4.0 * dpi, 4.0 * dpi
                cs, ci = 20.0 * dpi, 6.0 * dpi
                req = vchrome.ViewportChromeRequest(
                    flags=vchrome.REQ_HAS_TITLE | vchrome.REQ_HAS_CORNER,
                    region_w=w,
                    region_h=h,
                    text_w=tw,
                    text_h=th,
                    label_pad=lp,
                    chip_pad_x=px,
                    chip_pad_y=py,
                    arrow_w=aw,
                    arrow_half=ahalf,
                    arrow_h=ah,
                    corner_size=cs,
                    corner_inset=ci,
                )
                snap = layout.publish(req)
                assert snap.revision == prev_rev + 1
                prev_rev = snap.revision

                # Independently derived closed-form check
                exp_by = h - lp - th
                exp_tr = (lp - px, exp_by - py, lp + tw + px, exp_by + th + py)
                exp_ar = (exp_tr[2], exp_tr[1], exp_tr[2] + aw, exp_tr[3])
                exp_cr = (w - ci - cs, h - ci - cs, w - ci, h - ci)
                assert snap.title_rect == exp_tr, (snap.title_rect, exp_tr)
                assert snap.arrow_rect == exp_ar, (snap.arrow_rect, exp_ar)
                assert snap.corner_rect == exp_cr, (snap.corner_rect, exp_cr)

                items = snap.read_items()
                by_kind = {it["kind"]: it for it in items}
                assert by_kind[vchrome.ITEM_TITLE_CHIP]["rect"] == snap.title_rect
                assert by_kind[vchrome.ITEM_TITLE_ARROW]["rect"] == snap.arrow_rect
                assert by_kind[vchrome.ITEM_CORNER_BUTTON]["rect"] == snap.corner_rect

                # Every drawn rect is the exact rect returned by hit()
                for kind, mask, hit_kind in (
                    (vchrome.ITEM_TITLE_CHIP, vchrome.HIT_MASK_TITLE_CHIP, vchrome.HIT_TITLE_CHIP),
                    (vchrome.ITEM_TITLE_ARROW, vchrome.HIT_MASK_TITLE_ARROW, vchrome.HIT_TITLE_ARROW),
                    (vchrome.ITEM_CORNER_BUTTON, vchrome.HIT_MASK_CORNER_BUTTON, vchrome.HIT_CORNER_BUTTON),
                ):
                    r = by_kind[kind]["rect"]
                    cx, cy = (r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0
                    h_mid = snap.hit(cx, cy, mask)
                    assert h_mid["kind"] == hit_kind and h_mid["rect"] == r, (h_mid, r)
                    # Inclusive edges
                    assert snap.hit(r[0], r[1], mask)["kind"] == hit_kind
                    assert snap.hit(r[2], r[3], mask)["kind"] == hit_kind
                    # Just outside misses
                    assert snap.hit(r[0] - 0.5, cy, mask)["kind"] == vchrome.HIT_NONE
                    assert snap.hit(r[2] + 0.5, cy, mask)["kind"] == vchrome.HIT_NONE
    finally:
        layout.close()


@check("tab strip: 1, 4, 6 tabs and long localized label draw/hit + wheel cycling")
def _():
    layout = vchrome.ViewportChromeLayout()
    try:
        cases = (
            ("Perspective", "+"),
            ("Perspective", "Top", "Front", "Right", "+"),
            ("Perspective", "Top", "Front", "Right", "Back", "Bottom", "+"),
            ("Perspektivansicht — Hauptmodellierung (日本語テスト)", "Top", "+"),
        )
        for labels in cases:
            tabs = [
                vchrome.ViewportChromeTabInput(
                    text_width=7.0 * len(lbl),
                    flags=vchrome.TAB_FLAG_ADD if lbl == "+" else 0,
                )
                for lbl in labels
            ]
            req = vchrome.ViewportChromeRequest(
                flags=vchrome.REQ_HAS_TAB_STRIP,
                tab_strip_x0=100.0,
                tab_strip_y=20.0,
                tab_h=18.0,
                tab_pad_x=10.0,
                tab_gap=0.0,  # zero gap exercises abutting half-open right edge
            )
            snap = layout.publish(req, tabs=tabs, tab_labels=labels)
            items = snap.read_items()
            assert len(items) == len(labels)
            for idx, it in enumerate(items):
                r = it["rect"]
                assert snap.hit_tab(r[0], r[1]) == labels[idx]
                assert snap.hit_tab((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0) == labels[idx]
                assert snap.hit_tab(r[0], r[3]) is None  # top edge is half-open
                if idx + 1 < len(items):
                    # Shared x boundary belongs strictly to next tab
                    assert snap.hit_tab(r[2], r[1]) == labels[idx + 1]
                else:
                    assert snap.hit_tab(r[2], r[1]) is None

            real = [l for l in labels if l != "+"]
            assert snap.cycle_tab(real[0], 1) == real[1 % len(real)]
            assert snap.cycle_tab(real[0], -1) == real[-1]
            assert snap.cycle_tab(real[-1], 1) == real[0]
            assert snap.cycle_tab("Unknown", 1) == real[0]
            assert snap.cycle_tab("Unknown", -1) == real[-1]
            assert snap.cycle_tab("+", 1) == real[0]
    finally:
        layout.close()


@check("Osnap panel: 13-row layout, checkbox aux_rect, and half-open hit boundaries")
def _():
    labels = (
        "End", "Near", "Point", "Mid", "Cen", "Int", "Perp", "Tan",
        "Quad", "Knot", "Vertex", "Project", "Disable",
    )
    layout = vchrome.ViewportChromeLayout()
    try:
        rows = [vchrome.ViewportChromeOsnapInput(flags=vchrome.OSNAP_FLAG_IMPLEMENTED) for _ in labels]
        req = vchrome.ViewportChromeRequest(
            flags=vchrome.REQ_HAS_OSNAP_PANEL,
            osnap_x0=0.0,
            osnap_y_bottom=24.0,
            osnap_width=117.0,
            osnap_row_h=20.0,
            osnap_title_h=24.0,
            osnap_pad=6.0,
            osnap_box=13.0,
        )
        snap = layout.publish(req, osnap_rows=rows, osnap_labels=labels)
        assert snap.osnap_total_height == 296.0
        row_items = [it for it in snap.read_items() if it["kind"] == vchrome.ITEM_OSNAP_ROW]
        assert len(row_items) == 13
        assert row_items[0]["rect"] == (0.0, 270.0, 117.0, 290.0)
        assert row_items[-1]["rect"] == (0.0, 30.0, 117.0, 50.0)
        assert row_items[0]["aux_rect"] == (6.0, 273.0, 19.0, 286.0)
        # Half-open boundary checks
        assert snap.hit_osnap_row(0.0, 270.0) == "End"
        assert snap.hit_osnap_row(10.0, 290.0) is None
        assert snap.hit_osnap_row(10.0, 269.5) == "Near"
        assert snap.hit_osnap_row(117.0, 275.0) is None
    finally:
        layout.close()


@check("stale revision and closed handle raise StaleSnapshotError")
def _():
    layout = vchrome.ViewportChromeLayout()
    req = vchrome.ViewportChromeRequest(
        flags=vchrome.REQ_HAS_TITLE,
        region_h=400.0,
        text_w=60.0,
        text_h=12.0,
        label_pad=16.0,
        chip_pad_x=10.0,
        chip_pad_y=6.0,
        arrow_w=20.0,
        arrow_half=4.0,
        arrow_h=4.0,
    )
    snap1 = layout.publish(req)
    snap2 = layout.publish(req)
    assert snap2.revision == snap1.revision + 1
    for fn in (
        lambda: snap1.read_items(),
        lambda: snap1.hit(10.0, 370.0),
        lambda: snap1.cycle_tab("Top", 1),
    ):
        try:
            fn()
        except vchrome.StaleSnapshotError:
            pass
        else:
            raise AssertionError("stale snapshot was not rejected")
    layout.close()
    try:
        snap2.read_items()
    except vchrome.StaleSnapshotError:
        pass
    else:
        raise AssertionError("closed snapshot was not rejected")


@check("non-finite coordinates return no-hit cleanly and non-finite layout raises ValueError")
def _():
    rect = (6.0, 365.0, 98.0, 390.0)
    for bad in (float("nan"), float("inf"), float("-inf")):
        assert vchrome.hit_title(bad, 375.0, rect) is False
        assert vchrome.hit_title(50.0, bad, rect) is False
        assert vchrome.hit_title_arrow(bad, 375.0, rect, 20.0) is False
        assert vchrome.hit_corner_button(bad, 380.0, 600.0, 400.0, 20.0, 6.0) is False
        assert vchrome.hit_tab(bad, [("Top", 0.0, 40.0)]) is None
        assert vchrome.hit_osnap_panel_row(bad, 10.0, [("End", 0.0, 0.0, 100.0, 20.0)]) is None
        try:
            vchrome.compute_title_rect(bad, 12.0, 400.0, 16.0, 10.0, 6.0)
        except ValueError:
            pass
        else:
            raise AssertionError(f"non-finite text_w={bad!r} was not rejected")


@check("ui._publish_pane_chrome_snapshot prunes stale pane keys and closes native handles")
def _():
    import ast
    from types import SimpleNamespace

    ui_src = (ROOT / "narwhal3d" / "ui.py").read_text(encoding="utf-8")
    tree = ast.parse(ui_src, filename="narwhal3d/ui.py")
    wanted = {
        "_pane_key",
        "_pane_chrome_sig",
        "_prune_stale_pane_chrome",
        "_publish_pane_chrome_snapshot",
    }
    selected = [
        node for node in tree.body
        if isinstance(node, ast.FunctionDef) and node.name in wanted
    ]
    assert {n.name for n in selected} == wanted
    live_areas = []
    ns = {
        "_vchrome": vchrome,
        "_pane_chrome_layouts": {},
        "_pane_chrome_snapshots": {},
        "_view3d_areas": lambda: list(live_areas),
        "is_maximized": lambda: False,
        "_fpx": lambda px: float(px),
        "LABEL_PAD": 16.0,
        "views": SimpleNamespace(
            TITLE_CHIP_PAD_X=10.0,
            TITLE_CHIP_PAD_Y=6.0,
            TITLE_ARROW_W=20.0,
            TITLE_ARROW_HALF=4.0,
            TITLE_ARROW_H=4.0,
            CORNER_BUTTON=20.0,
            CORNER_INSET=6.0,
        ),
    }
    exec(compile(ast.Module(body=selected, type_ignores=[]), "narwhal3d/ui.py", "exec"), ns)
    publish = ns["_publish_pane_chrome_snapshot"]
    layouts = ns["_pane_chrome_layouts"]
    snapshots = ns["_pane_chrome_snapshots"]

    area_a = SimpleNamespace(x=0, y=0)
    area_b = SimpleNamespace(x=500, y=0)
    region = SimpleNamespace(width=500, height=400)
    live_areas[:] = [area_a, area_b]
    try:
        snap_a = publish(area_a, region, "Top", 30.0, 12.0)
        snap_b = publish(area_b, region, "Perspective", 70.0, 12.0)
        layout_b = layouts[(500, 0)]
        assert set(layouts) == {(0, 0), (500, 0)}
        assert set(snapshots) == {(0, 0), (500, 0)}
        assert snap_a.read_items() is not None
        assert snap_b.read_items() is not None

        # Close area_b: next publish for area_a must evict (500, 0) and destroy its native handle.
        live_areas[:] = [area_a]
        snap_a2 = publish(area_a, region, "Top", 30.0, 12.0)
        assert set(layouts) == {(0, 0)}
        assert set(snapshots) == {(0, 0)}
        assert layout_b.handle == 0
        assert snap_a2.read_items() is not None
        try:
            snap_b.read_items()
        except vchrome.StaleSnapshotError:
            pass
        else:
            raise AssertionError("evicted pane's native handle was not destroyed")

        # Transient empty _view3d_areas() (e.g. bpy.context.screen is None) must not wipe live panes.
        live_areas[:] = []
        publish(area_a, region, "Top", 30.0, 12.0)
        assert set(layouts) == {(0, 0)}
        assert set(snapshots) == {(0, 0)}
    finally:
        for lay in list(layouts.values()):
            lay.close()
        layouts.clear()
        snapshots.clear()


print(f"\n{'=' * 58}")
print(" Rust UI-core viewport chrome snapshot tests")
print(f"{'=' * 58}")
width = max(len(n) for n, _, _ in results)
for name, status, detail in results:
    mark = "OK " if status == "PASS" else "FAIL"
    print(f" [{mark}] {name.ljust(width)}  {detail}")
fails = [r for r in results if r[1] != "PASS"]
print(f"\n {len(results) - len(fails)}/{len(results)} passed")
sys.exit(1 if fails else 0)
