"""Focused ABI and adapter qualification for Rust Document Properties > Grid settings (#521)."""
from __future__ import annotations

import importlib.util
import math
import os
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
ADAPTER_PATH = ROOT / "narwhal3d" / "grid_settings.py"


def _load_module():
    spec = importlib.util.spec_from_file_location("_test_grid_settings", ADAPTER_PATH)
    mod = importlib.util.module_from_spec(spec)
    sys.modules["_test_grid_settings"] = mod
    spec.loader.exec_module(mod)
    return mod


def check(cond: bool, msg: str) -> None:
    if not cond:
        raise AssertionError(msg)


def expect_value_error(fn, substr: str) -> None:
    try:
        fn()
    except ValueError as exc:
        check(substr in str(exc), f"expected {substr!r} in {str(exc)!r}")
        return
    raise AssertionError(f"expected ValueError containing {substr!r}")


def test_missing_library_fails_closed() -> None:
    env = dict(os.environ)
    env["NARWHAL_UI_CORE_LIBRARY"] = str(ROOT / "nonexistent_narwhal_ui_core_lib.dll")
    code = (
        "import importlib.util, sys\n"
        f"spec = importlib.util.spec_from_file_location('gs', r'{ADAPTER_PATH}')\n"
        "mod = importlib.util.module_from_spec(spec)\n"
        "sys.modules['gs'] = mod\n"
        "spec.loader.exec_module(mod)\n"
        "try:\n"
        "    mod.GridSettings()\n"
        "except mod.GridSettingsNativeError as exc:\n"
        "    print('FAIL_CLOSED_OK:', type(exc).__name__)\n"
        "    sys.exit(0)\n"
        "print('UNEXPECTED_SUCCESS')\n"
        "sys.exit(1)\n"
    )
    res = subprocess.run(
        [sys.executable, "-B", "-c", code],
        env=env,
        capture_output=True,
        text=True,
        check=False,
        timeout=30,
    )
    check(res.returncode == 0, f"missing-library check failed: rc={res.returncode} stdout={res.stdout!r} stderr={res.stderr!r}")
    check("FAIL_CLOSED_OK: GridSettingsNativeError" in res.stdout, f"unexpected stdout: {res.stdout!r}")


def test_defaults_and_boundary(gs) -> None:
    lib = gs.library()
    check(int(lib.narwhal_ui_grid_settings_abi()) == 1, "ABI must be 1")

    d = gs.GridSettings()
    check(d.snap_spacing == 1.0, "default snap_spacing")
    check(d.minor_spacing == 1.0, "default minor_spacing")
    check(d.major_interval == 10, "default major_interval")
    check(d.grid_line_count == 200, "default grid_line_count")
    check(d.show_grid is True, "default show_grid")
    check(d.show_grid_axes is True, "default show_grid_axes")
    check(d.show_world_axes is True, "default show_world_axes")
    check(d.apply_to == gs.ACTIVE, "default apply_to")

    # Exact boundary: 100_000 accepted, 100_001 refused by Rust MAX_GRID_LINE_COUNT.
    at_max = gs.GridSettings(grid_line_count=100_000)
    check(at_max.grid_line_count == 100_000, "100_000 must be accepted")
    expect_value_error(
        lambda: gs.GridSettings(grid_line_count=100_001),
        "grid_line_count must be between 1 and",
    )


def test_validation_refusals(gs) -> None:
    for bad in (0, -1, -0.25, float("nan"), float("inf"), float("-inf"), True, False, "1"):
        expect_value_error(
            lambda v=bad: gs.GridSettings(snap_spacing=v),
            "snap_spacing must be a positive finite number",
        )
        expect_value_error(
            lambda v=bad: gs.GridSettings(minor_spacing=v),
            "minor_spacing must be a positive finite number",
        )

    for bad_int in (0, -5, 1.5, 10.0, True, False, "10"):
        expect_value_error(
            lambda v=bad_int: gs.GridSettings(major_interval=v),
            "major_interval must be a positive integer",
        )
        expect_value_error(
            lambda v=bad_int: gs.GridSettings(grid_line_count=v),
            "grid_line_count must be a positive integer",
        )

    for field in ("show_grid", "show_grid_axes", "show_world_axes"):
        for bad_bool in (1, 0, "true", None):
            expect_value_error(
                lambda f=field, v=bad_bool: gs.GridSettings(**{f: v}),
                f"{field} must be exactly True or False",
            )

    for bad_scope in ("", "both", "ALL", "ActiveViewport", 1, None):
        expect_value_error(
            lambda v=bad_scope: gs.GridSettings(apply_to=v),
            "apply_to must be exactly 'active' or 'all'",
        )


def test_to_dict_from_dict_and_copy(gs) -> None:
    custom = gs.GridSettings(
        snap_spacing=0.25,
        minor_spacing=2.5,
        major_interval=5,
        grid_line_count=500,
        show_grid=False,
        show_grid_axes=True,
        show_world_axes=False,
        apply_to=gs.ALL,
    )
    d = custom.to_dict()
    restored = gs.GridSettings.from_dict(d)
    check(restored == custom, "from_dict roundtrip")
    check(custom.copy(minor_spacing=4.0).minor_spacing == 4.0, "copy override")

    expect_value_error(
        lambda: gs.GridSettings.from_dict([1, 2, 3]),
        "grid settings must be restored from a mapping",
    )
    bad = dict(d)
    del bad["snap_spacing"]
    bad["extra_key"] = 42
    expect_value_error(
        lambda: gs.GridSettings.from_dict(bad),
        "invalid grid settings mapping: missing snap_spacing; unknown extra_key",
    )


def test_application_plan(gs) -> None:
    panes = ((0, 0), (640, 0), (0, 480))
    active_s = gs.GridSettings(minor_spacing=2.0, apply_to=gs.ACTIVE)
    plan = active_s.application_plan(panes, active_viewport_id=(640, 0))
    check(plan == (((640, 0), active_s),), "active plan")
    check(active_s.plan_for_viewports(panes, active_viewport_id=(640, 0)) == plan, "alias")

    expect_value_error(
        lambda: active_s.application_plan(panes, active_viewport_id=None),
        "active viewport ID is required for active scope",
    )
    expect_value_error(
        lambda: active_s.application_plan(panes, active_viewport_id=(999, 999)),
        "active viewport ID is not in viewport_ids",
    )
    expect_value_error(
        lambda: active_s.application_plan(((0, 0), (0, 0)), active_viewport_id=(0, 0)),
        "viewport_ids must contain unique IDs",
    )
    expect_value_error(
        lambda: active_s.application_plan(([0, 0],), active_viewport_id=(0, 0)),
        "viewport IDs must be hashable",
    )

    all_s = gs.GridSettings(minor_spacing=3.0, apply_to=gs.ALL)
    all_plan = all_s.application_plan(panes)
    check(all_plan == tuple((p, all_s) for p in panes), "all plan preserves order")


def test_store_apply_snap_sync_and_undo(gs) -> None:
    p_top, p_front, p_persp, p_right = (0, 0), (640, 0), (0, 480), (640, 480)
    d = gs.GridSettings()
    store = gs.GridSettingsStore({p_top: d, p_front: d, p_persp: d}, active_viewport_id=p_persp)
    try:
        check(store.viewport_ids == (p_top, p_front, p_persp), "viewport_ids")
        check(store.active_viewport_id == p_persp, "active_viewport_id")
        check(store.undo_count == 0 and store.undo() is False, "empty undo")

        # Apply ACTIVE
        s_active = gs.GridSettings(minor_spacing=2.5, apply_to=gs.ACTIVE)
        check(store.apply(s_active) == (p_persp,), "apply active changed")
        check(store.settings_for(p_persp) == s_active, "persp updated")
        check(store.settings_for(p_top) == d, "top unchanged")
        check(store.undo_count == 1, "undo count 1")

        # No-op apply does not push undo
        check(store.apply(s_active) == (), "noop apply")
        check(store.undo_count == 1, "noop undo count")

        # Apply ALL
        s_all = gs.GridSettings(snap_spacing=0.5, minor_spacing=5.0, apply_to=gs.ALL)
        check(store.apply(s_all) == (p_top, p_front, p_persp), "apply all changed")
        check(store.undo_count == 2, "undo count 2")

        # apply_snap_spacing ACTIVE then ALL
        check(store.apply_snap_spacing(0.25, gs.ACTIVE) == (p_persp,), "snap active")
        check(math.isclose(store.settings_for(p_persp).snap_spacing, 0.25), "persp snap 0.25")
        check(math.isclose(store.settings_for(p_persp).minor_spacing, 5.0), "persp minor preserved")
        check(math.isclose(store.settings_for(p_top).snap_spacing, 0.5), "top snap unchanged")

        check(store.apply_snap_spacing(2.0, gs.ALL) == (p_top, p_front, p_persp), "snap all")

        # sync_viewports: p_persp survives with its settings, p_front pruned, p_right gets defaults
        persp_before = store.settings_for(p_persp)
        store.sync_viewports((p_persp, p_right), active_viewport_id=p_right)
        check(store.viewport_ids == (p_persp, p_right), "synced viewport_ids")
        check(store.active_viewport_id == p_right, "synced active")
        check(store.settings_for(p_persp) == persp_before, "survivor preserved")
        check(store.settings_for(p_right) == d, "new viewport gets default")
        expect_value_error(lambda: store.settings_for(p_front), "unknown viewport ID")

        # active_viewport_id setter
        store.active_viewport_id = p_persp
        check(store.active_viewport_id == p_persp, "setter updates active")

        # Undo restores previous snapshot
        check(store.undo() is True, "undo succeeds")
        check(store.viewport_ids == (p_top, p_front, p_persp), "undo restores keys")
        check(math.isclose(store.settings_for(p_persp).snap_spacing, 0.25), "undo restores snap")
    finally:
        store.close()

    # Invalid store construction
    expect_value_error(lambda: gs.GridSettingsStore({}), "at least one viewport is required")
    expect_value_error(
        lambda: gs.GridSettingsStore({p_top: "not_settings"}),
        "viewport settings must be GridSettings values",
    )
    expect_value_error(
        lambda: gs.GridSettingsStore({p_top: d}, active_viewport_id=p_right),
        "active viewport ID is not in viewport settings",
    )


def test_invalidate_grid_caches(gs) -> None:
    batch = {"a": 1, "b": 2}
    extent = {"key": (1, 2, 3)}
    gs.invalidate_grid_caches(batch, extent)
    check(batch == {}, "batch cache cleared")
    check(extent["key"] is None, "extent cache key cleared")


def main() -> int:
    test_missing_library_fails_closed()
    gs = _load_module()
    test_defaults_and_boundary(gs)
    test_validation_refusals(gs)
    test_to_dict_from_dict_and_copy(gs)
    test_application_plan(gs)
    test_store_apply_snap_sync_and_undo(gs)
    test_invalidate_grid_caches(gs)
    print("PASS: test_grid_settings_native (7/7 checks)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
