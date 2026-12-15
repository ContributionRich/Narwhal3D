"""Focused Python adapter, bounded-ID lifetime, and ABI tests for #825.

Exercises `narwhal3d/native_grip_visibility.py` directly against the compiled
`narwhal_ui_core` shared library (`NARWHAL_UI_CORE_LIBRARY` or staged native
library). Covers independent literal controls, UTF-8 label independence,
fail-closed missing-library handling, `close()`/`reset()`/`reset_default_model()`
table reclamation, monotonic non-reused IDs across epochs, and repeated
document-replacement/deletion loops that bound retained adapter state while
pruning hidden drag targets.

Note: Blender/PIXI GUI runtime tests (`spike/test_trim_box_gui.py`,
`spike/test_native_painter_gui.py`, `spike/test_control_point_osnap.py`) require
the live Blender host runtime and are outside this standalone UI-core suite.
"""
from __future__ import annotations

import ast
import importlib.util
import os
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
ADAPTER_PATH = ROOT / "narwhal3d" / "native_grip_visibility.py"
STATE_PATH = ROOT / "narwhal3d" / "state.py"
UI_PATH = ROOT / "narwhal3d" / "ui.py"


def _load_adapter():
    spec = importlib.util.spec_from_file_location("_test_native_grip_visibility", ADAPTER_PATH)
    mod = importlib.util.module_from_spec(spec)
    sys.modules["_test_native_grip_visibility"] = mod
    spec.loader.exec_module(mod)
    return mod


def check(cond: bool, msg: str) -> None:
    if not cond:
        raise AssertionError(msg)


def test_missing_library_fails_closed() -> None:
    env = dict(os.environ)
    env["NARWHAL_UI_CORE_LIBRARY"] = str(ROOT / "nonexistent_narwhal_ui_core_lib.dll")
    code = (
        "import importlib.util, sys\n"
        f"spec = importlib.util.spec_from_file_location('ngv', r'{ADAPTER_PATH}')\n"
        "mod = importlib.util.module_from_spec(spec)\n"
        "spec.loader.exec_module(mod)\n"
        "try:\n"
        "    mod.GripVisibilityNative()\n"
        "except mod.GripVisibilityNativeError as exc:\n"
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
    check(
        res.returncode == 0 and "FAIL_CLOSED_OK: GripVisibilityNativeError" in res.stdout,
        f"missing library must fail closed with GripVisibilityNativeError: {res.stdout} {res.stderr}",
    )


def test_independent_controls_and_utf8_labels(ngv) -> None:
    ngv.reset_default_model()
    try:
        # Explicit={A}, selection={B}, suppressed={} -> shown={A, B}
        shown, sup = ngv.effective_points_on(["B"], ["A"], [], [])
        check(shown == {"A", "B"} and sup == set(), f"unexpected single-sel: {shown}, {sup}")

        # Selection={B, C} -> shown={A}; empty selection -> shown={A}
        shown_multi, _ = ngv.effective_points_on(["B", "C"], ["A"], [], ["B"])
        check(shown_multi == {"A"}, f"multi-selection leaked auto-grips: {shown_multi}")
        shown_empty, _ = ngv.effective_points_on([], ["A"], [], ["B", "C"])
        check(shown_empty == {"A"}, f"empty selection leaked auto-grips: {shown_empty}")

        # Stable selection B: suppress B -> absent; change to C -> resets; reselect B -> restored
        shown1, sup1 = ngv.effective_points_on(["B"], ["A"], [], [])
        check(shown1 == {"A", "B"} and sup1 == set(), f"select B failed: {shown1}, {sup1}")
        shown2, sup2 = ngv.effective_points_on(["B"], ["A"], ["B"], ["B"])
        check(shown2 == {"A"} and sup2 == {"B"}, f"suppress B failed: {shown2}, {sup2}")
        shown3, sup3 = ngv.effective_points_on(["C"], ["A"], ["B"], ["B"])
        check(shown3 == {"A", "C"} and sup3 == set(), f"selection change did not reset suppression: {shown3}, {sup3}")
        shown4, sup4 = ngv.effective_points_on(["B"], ["A"], sup3, ["C"])
        check(shown4 == {"A", "B"} and sup4 == set(), f"reselect B failed: {shown4}, {sup4}")

        # Prune selected grips: {(B, 0), (A, 1)} with showing={A} -> {(A, 1)}
        retained = ngv.prune_selected_grips(["A"], [("B", 0), ("A", 1)])
        check(retained == {("A", 1)}, f"unexpected retained grips: {retained}")

        # Print-pane suppression
        check(ngv.is_print_pane_suppressed("P", "P") is True, "print pane P must suppress")
        check(ngv.is_print_pane_suppressed("Q", "P") is False, "non-print pane Q must not suppress")

        # Classification + UTF-8 label independence ("曲線 λ")
        doc_pts = [("Pt1", (1.0, 2.0, 3.0))]
        cp_rows = [
            ("曲線 λ", 0, (10.0, 0.0, 0.0)),
            ("曲線 λ", 1, (20.0, 0.0, 0.0)),
            ("ascii", 2, (30.0, 0.0, 0.0)),
        ]
        ride = lambda name, world: (name, world[0] + 5.0)
        pts_p, plain_p, active_p = ngv.classify_marker_rows(
            doc_pts, cp_rows, [("曲線 λ", 1)], ride, pane="P", print_pane="P"
        )
        check((pts_p, plain_p, active_p) == ([], [], []), "print pane must suppress marker jobs")

        pts_q, plain_q, active_q = ngv.classify_marker_rows(
            doc_pts, cp_rows, [("曲線 λ", 1)], ride, pane="Q", print_pane="P"
        )
        check(pts_q == [(1.0, 2.0, 3.0)], f"unexpected doc points: {pts_q}")
        check(plain_q == [("曲線 λ", 15.0), ("ascii", 35.0)], f"unexpected plain grips: {plain_q}")
        check(active_q == [("曲線 λ", 25.0)], f"unexpected active grips: {active_q}")
    finally:
        ngv.reset_default_model()


def test_repeated_document_replacement_and_deletion_bounds_state(ngv) -> None:
    """Exercise default_model() across many document replacements and object deletions
    without calling close(), verifying bounded Python ID state, non-reuse of live IDs,
    and pruning of hidden drag targets.
    """
    ngv.reset_default_model()
    try:
        m = ngv.default_model()
        seen_obj_ids: set[int] = set()
        seen_pane_ids: set[int] = set()
        prev_sel: list[str] = []

        for doc_idx in range(250):
            obj = f"doc_{doc_idx}_曲線_{doc_idx}"
            extra_explicit = f"doc_{doc_idx}_explicit"
            pane = f"pane_{doc_idx}"
            print_pane = f"print_{doc_idx}"

            # Select object + explicit object in current document.
            shown, sup = ngv.effective_points_on([obj], [extra_explicit], [], prev_sel)
            check(shown == {obj, extra_explicit} and sup == set(), f"doc {doc_idx} shown mismatch: {shown}")
            stats = m.stats()
            # Only the live selection/suppressed object stays retained after the call;
            # transient explicit keys are reclaimed immediately.
            check(stats["obj_entries"] <= 1, f"unbounded obj_entries after effective_points_on: {stats}")
            check(stats["pane_entries"] == 0, f"pane_entries leaked: {stats}")

            # Verify live object ID was never previously issued.
            live_id = m._obj_ids.id_for(obj)
            check(live_id not in seen_obj_ids, f"object ID {live_id} reused across documents")
            seen_obj_ids.add(live_id)

            # Simulate active drag target on old object + current object, then delete old/current objects.
            old_obj = f"doc_{doc_idx - 1}_曲線_{doc_idx - 1}"
            retained = ngv.prune_selected_grips([obj], [(old_obj, 0), (obj, 2)])
            check(retained == {(obj, 2)}, f"stale drag target survived across doc {doc_idx}: {retained}")
            check(m.stats()["obj_entries"] == 0, f"obj_entries not reclaimed after prune: {m.stats()}")

            # Now delete `obj` (empty showing set) and ensure hidden drag target is pruned.
            pruned_after_delete = ngv.prune_selected_grips([], [(obj, 2)])
            check(pruned_after_delete == set(), f"hidden drag target not pruned after deletion: {pruned_after_delete}")
            check(m.stats()["obj_entries"] == 0, f"obj_entries not zero after deletion prune: {m.stats()}")

            # Exercise distinct pane keys across documents.
            check(ngv.is_print_pane_suppressed(pane, print_pane) is False, "distinct panes suppressed")
            check(m.stats()["pane_entries"] == 0, f"pane_entries retained after call: {m.stats()}")
            next_pane_id = m.stats()["next_pane_id"]
            check(next_pane_id not in seen_pane_ids, "pane ID counter failed to advance")
            seen_pane_ids.add(next_pane_id)

            # Exercise classify_marker_rows across documents.
            pts, plain, active = ngv.classify_marker_rows(
                [(obj, (0.0, 0.0, 0.0))],
                [(obj, 2, (1.0, 2.0, 3.0))],
                [(obj, 2)],
                lambda n, w: (n, w),
                pane=pane,
                print_pane=print_pane,
            )
            check(len(pts) == 1 and plain == [] and active == [(obj, (1.0, 2.0, 3.0))], "marker classification mismatch")
            check(m.stats()["obj_entries"] == 0 and m.stats()["pane_entries"] == 0,
                  f"tables not reclaimed after classify: {m.stats()}")

            prev_sel = [obj]

        # Even across 250 documents * multiple objects/panes, final retained state is empty.
        final_stats = m.stats()
        check(final_stats["obj_entries"] == 0 and final_stats["pane_entries"] == 0,
              f"retained state must remain bounded at 0: {final_stats}")
        check(final_stats["next_obj_id"] > 250, f"monotonic obj counter did not advance: {final_stats}")

        # Now test explicit document-replacement reset via reset_default_model():
        # live selection in epoch 1 must be cleared and epoch 2 must not reuse prior IDs.
        ngv.effective_points_on(["SharedName"], [], [], [])
        id_epoch_1 = m._obj_ids.id_for("SharedName")
        epoch_1 = m.stats()["epoch"]
        ngv.reset_default_model()
        check(m.stats()["closed"] == 1 and m.stats()["obj_entries"] == 0 and m.stats()["pane_entries"] == 0,
              f"reset_default_model must close and clear previous singleton: {m.stats()}")

        m2 = ngv.default_model()
        check(m2 is not m and m2.stats()["epoch"] == epoch_1 + 1, "new singleton epoch mismatch")
        ngv.effective_points_on(["SharedName"], [], [], [])
        id_epoch_2 = m2._obj_ids.id_for("SharedName")
        check(id_epoch_2 > id_epoch_1, f"ID reused across reset_default_model: {id_epoch_1} vs {id_epoch_2}")
    finally:
        ngv.reset_default_model()


def test_close_reset_and_error_reclamation(ngv) -> None:
    model = ngv.GripVisibilityNative(max_obj_entries=4, max_pane_entries=2)
    try:
        shown, _ = model.effective_points_on(["KeepLive"], ["TransientExp"], [], [])
        check(shown == {"KeepLive", "TransientExp"}, "unexpected shown")
        check(len(model._obj_ids) == 1, f"expected only KeepLive retained, got {len(model._obj_ids)}")
        live_id_before = model._obj_ids.id_for("KeepLive")

        # Failing call (> max_obj_entries) must raise and reclaim temporary keys, keeping KeepLive intact.
        try:
            model.effective_points_on(["KeepLive"], ["X1", "X2", "X3", "X4"], [], ["KeepLive"])
            raise AssertionError("expected GripVisibilityNativeError on table bound")
        except ngv.GripVisibilityNativeError:
            pass
        check(len(model._obj_ids) == 1 and model._obj_ids.id_for("KeepLive") == live_id_before,
              "failed call corrupted live ID table")

        # Invalid grip index must raise and leave live table clean.
        try:
            model.prune_selected_grips(["KeepLive"], [("BadObj", -1)])
            raise AssertionError("expected GripVisibilityNativeError on negative grip index")
        except ngv.GripVisibilityNativeError:
            pass
        check(len(model._obj_ids) == 1 and model._obj_ids.id_for("KeepLive") == live_id_before,
              "failed grip prune corrupted live ID table")

        # reset() clears tables, increments epoch, resets revision, and never reuses live_id_before.
        model.reset()
        st = model.stats()
        check(st["epoch"] == 2 and st["revision"] == 0 and st["obj_entries"] == 0 and st["pane_entries"] == 0,
              f"reset state mismatch: {st}")
        model.effective_points_on(["KeepLive"], [], [], [])
        live_id_after = model._obj_ids.id_for("KeepLive")
        check(live_id_after > live_id_before, f"reset reused old ID: {live_id_before} -> {live_id_after}")
    finally:
        model.close()

    check(model.stats()["closed"] == 1, "close did not mark handle closed")
    check(len(model._obj_ids) == 0 and len(model._pane_ids) == 0, "close did not clear ID tables")

    # Closed handle fails closed without mutating ID tables.
    for fn in (
        lambda: model.effective_points_on(["A"], [], [], []),
        lambda: model.prune_selected_grips(["A"], [("A", 0)]),
        lambda: model.is_print_pane_suppressed("P", "P"),
        lambda: model.classify_marker_rows([], [("A", 0, (0.0, 0.0, 0.0))], [], lambda n, w: w),
        lambda: model.reset(),
    ):
        try:
            fn()
            raise AssertionError("closed model call must fail")
        except ngv.GripVisibilityNativeError:
            pass
    check(len(model._obj_ids) == 0 and len(model._pane_ids) == 0, "closed call mutated ID tables")


def test_host_lifecycle_boundaries_wired() -> None:
    """Verify host document-replacement (`state.py::AppState.set_model`) and UI
    teardown/clear (`ui.py::{clear_points_on, unregister}`) call `reset_default_model`.
    """
    state_tree = ast.parse(STATE_PATH.read_text(encoding="utf-8"))
    app_state_cls = next(
        n for n in state_tree.body if isinstance(n, ast.ClassDef) and n.name == "AppState"
    )
    set_model_fn = next(
        n for n in app_state_cls.body if isinstance(n, ast.FunctionDef) and n.name == "set_model"
    )
    state_calls = {
        n.func.attr
        for n in ast.walk(set_model_fn)
        if isinstance(n, ast.Call) and isinstance(n.func, ast.Attribute)
    }
    check("reset_default_model" in state_calls, "AppState.set_model must reset grip visibility singleton")

    ui_tree = ast.parse(UI_PATH.read_text(encoding="utf-8"))
    for fn_name in ("clear_points_on", "unregister"):
        fn_node = next(
            n for n in ui_tree.body if isinstance(n, ast.FunctionDef) and n.name == fn_name
        )
        ui_calls = {
            n.func.attr
            for n in ast.walk(fn_node)
            if isinstance(n, ast.Call) and isinstance(n.func, ast.Attribute)
        }
        check(
            "reset_default_model" in ui_calls,
            f"ui.{fn_name} must call reset_default_model()",
        )


def main() -> None:
    test_missing_library_fails_closed()
    ngv = _load_adapter()
    test_independent_controls_and_utf8_labels(ngv)
    test_repeated_document_replacement_and_deletion_bounds_state(ngv)
    test_close_reset_and_error_reclamation(ngv)
    test_host_lifecycle_boundaries_wired()
    print("PASS: spike/test_ui_grip_visibility.py")


if __name__ == "__main__":
    main()
