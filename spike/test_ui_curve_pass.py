"""Focused ABI and adapter qualification for Rust curve-pass & zoom re-tessellation (#387)."""
from __future__ import annotations

import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
ADAPTER_PATH = ROOT / "narwhal3d" / "native_curve_pass.py"
GOLDEN_PATH = ROOT / "native" / "ui_core" / "tests" / "data" / "curve_pass_golden.json"
PROVENANCE_PATH = ROOT / "native" / "ui_core" / "tests" / "data" / "curve_pass_golden.provenance.json"


def _load_adapter():
    spec = importlib.util.spec_from_file_location("_test_native_curve_pass", ADAPTER_PATH)
    mod = importlib.util.module_from_spec(spec)
    sys.modules["_test_native_curve_pass"] = mod
    spec.loader.exec_module(mod)
    return mod


def _identity_mat(offset_x: float = 0.0) -> list[float]:
    return [
        1.0, 0.0, 0.0, offset_x,
        0.0, 1.0, 0.0, 0.0,
        0.0, 0.0, 1.0, 0.0,
        0.0, 0.0, 0.0, 1.0,
    ]


def check(cond: bool, msg: str) -> None:
    if not cond:
        raise AssertionError(msg)


def test_missing_library_fails_closed() -> None:
    env = dict(os.environ)
    env["NARWHAL_UI_CORE_LIBRARY"] = str(ROOT / "nonexistent_narwhal_ui_core_lib.dll")
    code = (
        "import importlib.util, sys\n"
        f"spec = importlib.util.spec_from_file_location('ncp', r'{ADAPTER_PATH}')\n"
        "mod = importlib.util.module_from_spec(spec)\n"
        "spec.loader.exec_module(mod)\n"
        "try:\n"
        "    mod.CurvePassNative()\n"
        "except mod.CurvePassNativeError as exc:\n"
        "    print('FAIL_CLOSED_OK:', type(exc).__name__)\n"
        "    sys.exit(0)\n"
        "print('UNEXPECTED_SUCCESS')\n"
        "sys.exit(1)\n"
    )
    res = subprocess.run(
        [sys.executable, "-c", code],
        env=env,
        capture_output=True,
        text=True,
        check=False,
    )
    check(res.returncode == 0 and "FAIL_CLOSED_OK: CurvePassNativeError" in res.stdout,
          f"missing library must fail closed with CurvePassNativeError: {res.stdout} {res.stderr}")


def test_golden_parity_and_independent_rules(ncp) -> None:
    golden = json.loads(GOLDEN_PATH.read_text(encoding="utf-8"))
    prov = json.loads(PROVENANCE_PATH.read_text(encoding="utf-8"))
    check(prov["issue"] == 387 and bool(prov["source_commit"]), "golden provenance present")

    eng = ncp.CurvePassNative()
    try:
        names = [f"c{i:02d}" for i in range(70)]
        curves = [
            {
                "name": n,
                "count": 10,
                "rgba": [1.0, 0.0, 0.0, 1.0] if i < 2 else None,
            }
            for i, n in enumerate(names)
        ]

        def sync_step(now: float) -> dict:
            pf = eng.call(ncp.OP_SYNC_PREFLIGHT, {"doc_key": "doc-1"})
            if pf["need_hidden"]:
                eng.call(ncp.OP_SET_HIDDEN, {"hidden": []})
            if pf["doc_moved"]:
                eng.call(ncp.OP_RECONCILE, {"present": names, "doc_key": "doc-1"})
            dec = eng.call(
                ncp.OP_SYNC_DECIDE,
                {"items_ver": 1, "doc_moved": pf["doc_moved"], "now": now},
            )
            if dec["should_fold"]:
                eng.call(
                    ncp.OP_COMMIT_FOLD,
                    {
                        "items_ver": 1,
                        "present": names,
                        "curves": curves,
                        "wire_rgb": [0.1, 0.2, 0.3],
                        "now": now,
                    },
                )
                eng.call(ncp.OP_COMMIT_PLAN, {"candidates": []})
            elif dec["needs_plan"]:
                cands = [
                    {"name": n, "exists": True, "app_drawn": True}
                    for n in dec["changed_names"]
                ]
                eng.call(ncp.OP_COMMIT_PLAN, {"candidates": cands})
            return eng.call(ncp.OP_STATS, {"builds": 0, "errors": 0})

        cp = golden["curve_pass"]
        check(sync_step(10.0) == cp["initial"], "initial fold stats match golden")
        pass_names = eng.call(ncp.OP_PASS_NAMES, {"present": names})["names"]
        check(len(pass_names) == cp["initial_names_count"], "initial pass_names count matches")
        check(sync_step(10.5) == cp["idle"], "idle redraw does not fold")

        # 64 dirty never folds even after 2s
        eng.call(ncp.OP_DISPLAY_CHANGED, {"names": names[:64], "removed": False, "now": 11.0})
        check(sync_step(13.0) == cp["dirty_64"], "64 dirty does not fold")

        # 65th dirty triggers max-age fold (fold_t=10.0, now=13.05 > 1.0s)
        eng.call(ncp.OP_DISPLAY_CHANGED, {"names": [names[64]], "removed": False, "now": 13.05})
        check(sync_step(13.05) == cp["max_age_fold"], "65 dirty max-age folds")

        # 65 dirty at 13.10: before 0.3s settle -> no fold
        eng.call(ncp.OP_DISPLAY_CHANGED, {"names": names[:65], "removed": False, "now": 13.10})
        check(sync_step(13.35) == cp["before_settle"], "before 0.3s settle does not fold")

        # Navigating blocks settle fold
        eng.call(ncp.OP_NOTE_USER_INTERACTION, {"now": 13.45})
        check(eng.call(ncp.OP_NAVIGATING, {"now": 13.50})["navigating"] is True, "navigating active")
        check(sync_step(13.50) == cp["while_nav"], "navigating suppresses fold")

        # After nav quiet window (0.25s), settles and folds
        check(eng.call(ncp.OP_NAVIGATING, {"now": 13.75})["navigating"] is False, "navigating quiet")
        check(sync_step(13.75) == cp["after_settle"], "after nav quiet folds")

        # Dirty segment subtraction for c00 (offset 0, len 10 in group 0 total 20) -> [[10, 10]]
        eng.call(ncp.OP_DISPLAY_CHANGED, {"names": ["c00"], "removed": False, "now": 14.0})
        dec = eng.call(ncp.OP_SYNC_DECIDE, {"items_ver": 1, "doc_moved": False, "now": 14.0})
        plan = eng.call(
            ncp.OP_COMMIT_PLAN,
            {"candidates": [{"name": n, "exists": True, "app_drawn": True} for n in dec["changed_names"]]},
        )
        check(plan["plan"] == cp["plan_after_c00_dirty"], f"plan mismatch: {plan['plan']}")

        # Record staleness & style checks
        st_res = eng.call(ncp.OP_RECORD_STALE, {"name": "c00", "key_matches": True, "rec_serial": 0})
        check(st_res["stale"] is True, "c00 with older serial is stale")
        style_layer = eng.call(
            ncp.OP_CURVE_STYLE,
            {"layer_rgba": [0.5, 0.25, 0.75, 1.0], "wire_rgb": [0.1, 0.2, 0.3]},
        )
        check(style_layer == {"rgba": [0.5, 0.25, 0.75, 1.0], "width": 1.0}, "layer style")
        style_wire = eng.call(
            ncp.OP_CURVE_STYLE,
            {"layer_rgba": None, "wire_rgb": [0.1, 0.2, 0.3]},
        )
        check(style_wire == {"rgba": [0.1, 0.2, 0.3, 1.0], "width": 1.0}, "wire style")

        # Zoom re-tessellation scheduling & queue
        zr = golden["zoom_retess"]
        eng.call(ncp.OP_FORGET_DENSITIES, {})
        z1 = eng.call(
            ncp.OP_NOTE_VIEW_ZOOM,
            {
                "region_ptr": 1001,
                "ppu": 100.0,
                "view_matrix": _identity_mat(0.0),
                "view_distance": 10.0,
                "is_perspective": True,
                "doc_key": "doc-1",
                "now": 20.0,
            },
        )
        check(z1["should_arm"] is True and z1["target_ppu"] == 100.0, "initial zoom arms")

        # Tick while navigating defers by 0.25s; after quiet replans at 100.0
        t_nav = eng.call(
            ncp.OP_RETESS_TICK_BEGIN,
            {"live_regions": [1001], "doc_key": "doc-1", "now": 20.10},
        )
        check(t_nav["action"] == "defer_nav" and t_nav["defer_s"] == 0.25, "tick defers during nav")
        t_replan = eng.call(
            ncp.OP_RETESS_TICK_BEGIN,
            {"live_regions": [1001], "doc_key": "doc-1", "now": 20.30},
        )
        check(t_replan["action"] == "replan" and t_replan["ppu"] == 100.0, "tick replans after quiet")

        # Queue parity (live deferred vs full)
        cands = [
            {"name": "on_coarse", "length": 10.0, "visible": True, "display_tol": 0.1, "mesh_state": [1, 1, 10, 0.1]},
            {"name": "on_dense", "length": 10.0, "visible": True, "display_tol": 0.001, "mesh_state": [2, 2, 50, 0.001]},
            {"name": "off_coarse", "length": 10.0, "visible": False, "display_tol": 0.1, "mesh_state": [3, 3, 10, 0.1]},
            {"name": "on_ok", "length": 10.0, "visible": True, "display_tol": 0.001, "mesh_state": [4, 4, 20, 0.001]},
        ]
        eng.call(ncp.OP_RECORD_DENSITY, {"name": "on_dense", "want": 500, "mesh_state": [2, 2, 50, 0.001]})
        q_live = eng.call(
            ncp.OP_RETESS_PLAN_QUEUE,
            {
                "ppu": 100.0,
                "doc_key": "doc-1",
                "use_visible": True,
                "deferred_mode": True,
                "commit_job": True,
                "candidates": cands,
            },
        )
        check(q_live["queue"] == zr["queue_live"], f"live queue mismatch: {q_live['queue']}")
        check(q_live["deferred"] == zr["deferred_live"], f"live deferred mismatch: {q_live['deferred']}")

        # Finish pass so done_deferred == 1, done_ppu == 100.0, done_moved == 20.0
        fin = eng.call(ncp.OP_RETESS_TICK_FINISH, {"remaining": 0, "doc_key": "doc-1", "failed": False})
        check(fin["next_interval"] is None, "completed tick returns None")

        # Small zoom with same view does not arm; pan with deferred==1 arms
        z2 = eng.call(
            ncp.OP_NOTE_VIEW_ZOOM,
            {
                "region_ptr": 1001,
                "ppu": 105.0,
                "view_matrix": _identity_mat(0.0),
                "view_distance": 10.0,
                "is_perspective": True,
                "doc_key": "doc-1",
                "now": 21.0,
            },
        )
        check(z2["should_arm"] is False, "small zoom same view does not arm")
        z3 = eng.call(
            ncp.OP_NOTE_VIEW_ZOOM,
            {
                "region_ptr": 1001,
                "ppu": 105.0,
                "view_matrix": _identity_mat(1.0),
                "view_distance": 10.0,
                "is_perspective": True,
                "doc_key": "doc-1",
                "now": 22.0,
            },
        )
        check(z3["should_arm"] is True, "pan with deferred curve arms")

        # Full queue matches golden
        q_full = eng.call(
            ncp.OP_RETESS_PLAN_QUEUE,
            {
                "ppu": 100.0,
                "doc_key": "doc-1",
                "use_visible": True,
                "deferred_mode": False,
                "commit_job": False,
                "candidates": cands,
            },
        )
        check(q_full["queue"] == zr["queue_full"], f"full queue mismatch: {q_full['queue']}")

        # Error rejection on bad op and closed handle
        try:
            eng.call(999, {})
            raise AssertionError("bad op must fail")
        except ncp.CurvePassNativeError:
            pass
    finally:
        eng.close()

    try:
        eng.call(ncp.OP_STATS, {})
        raise AssertionError("closed handle must fail")
    except ncp.CurvePassNativeError:
        pass


def main() -> None:
    ncp = _load_adapter()
    test_missing_library_fails_closed()
    test_golden_parity_and_independent_rules(ncp)
    print("PASS: spike/test_ui_curve_pass.py")


if __name__ == "__main__":
    main()
