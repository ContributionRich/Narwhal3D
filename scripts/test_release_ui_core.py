#!/usr/bin/env python3
"""Source-only UI-core packaging gates; no native build, VM or release operation.

Python exercises packaging orchestration with ctypes doubles and synthetic PE
bytes. Mutation checks run in memory, never modifying application/native sources.
"""
import ast
import copy
import inspect
import io
import json
from pathlib import Path
import re

import struct
import sys
import tempfile
import textwrap
import tomllib
import types
import unittest
from unittest.mock import patch

import build_linux_native as common
from source_tools import AuditError
from check_pure_core import PURE_CORE_PARSE_IDENTITY

ROOT = Path(__file__).resolve().parents[1]
SO, DLL = "libnarwhal_ui_core.so", "narwhal_ui_core.dll"
EXPORTS = ('narwhal_editor_abi',
 'narwhal_editor_close',
 'narwhal_editor_edit',
 'narwhal_editor_read',
 'narwhal_popup_abi',
 'narwhal_popup_apply',
 'narwhal_popup_destroy',
 'narwhal_popup_draw_list',
 'narwhal_popup_guards',
 'narwhal_popup_hit',
 'narwhal_popup_paint_items',
 'narwhal_popup_panel',
 'narwhal_popup_present',
 'narwhal_popup_rows',
 'narwhal_transcript_abi',
 'narwhal_transcript_apply',
 'narwhal_transcript_capabilities',
 'narwhal_transcript_close',
 'narwhal_transcript_read',
 'narwhal_transcript_release',
 'narwhal_transcript_stats',
 'narwhal_ui_ai_panel_abi',
 'narwhal_ui_ai_panel_anchored_offset_v1',
 'narwhal_ui_ai_panel_chrome_v1',
 'narwhal_ui_ai_panel_click_v1',
 'narwhal_ui_ai_panel_review_event_v1',
 'narwhal_ui_ai_panel_tables_v1',
 'narwhal_ui_ai_panel_transcript_event_v1',
 'narwhal_ui_ai_panel_transcript_layout_v1',
 'narwhal_ui_ai_panel_transcript_view_v1',
 'narwhal_ui_ai_settings_popup_abi',
 'narwhal_ui_ai_settings_popup_call',
 'narwhal_ui_brep_preview_abi',
 'narwhal_ui_brep_preview_wireframe',
 'narwhal_ui_click_policy_v1',
 'narwhal_ui_cmdbar_abi',
 'narwhal_ui_cmdbar_apply',
 'narwhal_ui_cmdbar_hit',
 'narwhal_ui_cmdbar_paint_abi',
 'narwhal_ui_cmdbar_paint_hit',
 'narwhal_ui_cmdbar_paint_info',
 'narwhal_ui_cmdbar_paint_preview',
 'narwhal_ui_cmdbar_paint_publish',
 'narwhal_ui_cmdbar_paint_select_clear',
 'narwhal_ui_cmdbar_paint_select_column_x',
 'narwhal_ui_cmdbar_paint_select_copy',
 'narwhal_ui_cmdbar_paint_select_drag',
 'narwhal_ui_cmdbar_paint_select_press',
 'narwhal_ui_cmdbar_paint_select_release',
 'narwhal_ui_cmdbar_paint_select_state',
 'narwhal_ui_cmdbar_read',
 'narwhal_ui_cmdbar_select_abi',
 'narwhal_ui_cmdbar_select_clear',
 'narwhal_ui_cmdbar_select_drag',
 'narwhal_ui_cmdbar_select_press',
 'narwhal_ui_cmdbar_select_range',
 'narwhal_ui_cmdbar_select_release',
 'narwhal_ui_cmdbar_select_row_span',
 'narwhal_ui_color_convert',
 'narwhal_ui_completion_abi',
 'narwhal_ui_completion_apply',
 'narwhal_ui_completion_hit',
 'narwhal_ui_completion_read',
 'narwhal_ui_completion_step',
 'narwhal_ui_content_abi',
 'narwhal_ui_content_read',
 'narwhal_ui_core_host_attach',
 'narwhal_ui_core_host_attached',
 'narwhal_ui_curve_pass_abi',
 'narwhal_ui_curve_pass_call',
 'narwhal_ui_curve_pass_create',
 'narwhal_ui_curve_pass_destroy',
 'narwhal_ui_display_panel_layout',
 'narwhal_ui_draw_list_abi',
 'narwhal_ui_draw_list_begin',
 'narwhal_ui_draw_list_blend',
 'narwhal_ui_draw_list_clip_pop',
 'narwhal_ui_draw_list_clip_push',
 'narwhal_ui_draw_list_discard',
 'narwhal_ui_draw_list_finish',
 'narwhal_ui_draw_list_image',
 'narwhal_ui_draw_list_line_width',
 'narwhal_ui_draw_list_lines',
 'narwhal_ui_draw_list_projected',
 'narwhal_ui_draw_list_rect',
 'narwhal_ui_draw_list_text',
 'narwhal_ui_draw_list_text_clip',
 'narwhal_ui_draw_list_text_raw',
 'narwhal_ui_draw_list_tris',
 'narwhal_ui_draw_list_validate',
 'narwhal_ui_glyph_abi',
 'narwhal_ui_glyph_batch',
 'narwhal_ui_glyph_bounds',
 'narwhal_ui_grid_render_abi',
 'narwhal_ui_grid_render_parameters',
 'narwhal_ui_grid_settings_abi',
 'narwhal_ui_grid_settings_call',
 'narwhal_ui_grid_settings_create',
 'narwhal_ui_grid_settings_destroy',
 'narwhal_ui_grip_visibility_abi',
 'narwhal_ui_grip_visibility_create',
 'narwhal_ui_grip_visibility_destroy',
 'narwhal_ui_grip_visibility_update',
 'narwhal_ui_group_candidates_v1',
 'narwhal_ui_gumball_apply_drag_strength',
 'narwhal_ui_gumball_build',
 'narwhal_ui_gumball_clamp_drag_strength',
 'narwhal_ui_gumball_free_translation',
 'narwhal_ui_gumball_is_relocated',
 'narwhal_ui_gumball_move_distance',
 'narwhal_ui_gumball_pick',
 'narwhal_ui_gumball_plane_delta',
 'narwhal_ui_gumball_policy_abi',
 'narwhal_ui_gumball_policy_eval',
 'narwhal_ui_gumball_project_onto_axis',
 'narwhal_ui_gumball_relocate_drag_delta',
 'narwhal_ui_gumball_relocate_offset',
 'narwhal_ui_gumball_relocated_origin',
 'narwhal_ui_gumball_rotate_angle',
 'narwhal_ui_gumball_rotate_frame_axes',
 'narwhal_ui_gumball_scale_axis_direction',
 'narwhal_ui_gumball_scale_factor',
 'narwhal_ui_gumball_scale_from_distance',
 'narwhal_ui_gumball_shade',
 'narwhal_ui_gumball_shift_rotate_angle',
 'narwhal_ui_gumball_snapped_origin_delta',
 'narwhal_ui_gumball_translation',
 'narwhal_ui_gumball_widget_abi',
 'narwhal_ui_hover_highlight_abi',
 'narwhal_ui_hover_highlight_snapshot',
 'narwhal_ui_keymap_policy_abi',
 'narwhal_ui_keymap_policy_eval_v1',
 'narwhal_ui_keymap_policy_tables_v1',
 'narwhal_ui_layers_panel_abi',
 'narwhal_ui_layers_panel_filter',
 'narwhal_ui_layers_panel_hit',
 'narwhal_ui_layers_panel_interact',
 'narwhal_ui_layers_panel_layout',
 'narwhal_ui_library_panel_abi',
 'narwhal_ui_library_panel_call',
 'narwhal_ui_library_panel_create',
 'narwhal_ui_library_panel_destroy',
 'narwhal_ui_modal_abi',
 'narwhal_ui_modal_guard',
 'narwhal_ui_modal_plan',
 'narwhal_ui_nav_abi',
 'narwhal_ui_nav_is_competitor',
 'narwhal_ui_nav_map',
 'narwhal_ui_nav_mmb_message',
 'narwhal_ui_nav_rmb_step',
 'narwhal_ui_nav_tables',
 'narwhal_ui_object_properties_abi',
 'narwhal_ui_object_properties_call',
 'narwhal_ui_orbit_pivot_abi',
 'narwhal_ui_orbit_pivot_resolve',
 'narwhal_ui_orbit_pivot_step',
 'narwhal_ui_picture_ghost_abi',
 'narwhal_ui_picture_ghost_layout',
 'narwhal_ui_pointer_abi',
 'narwhal_ui_pointer_plan',
 'narwhal_ui_popup_paint_abi',
 'narwhal_ui_popup_paint_snapshot',
 'narwhal_ui_popup_rect_intersect',
 'narwhal_ui_popup_region_rect',
 'narwhal_ui_preview_pass_abi',
 'narwhal_ui_preview_pass_build',
 'narwhal_ui_preview_pass_color',
 'narwhal_ui_print_dialog_abi',
 'narwhal_ui_print_dialog_call',
 'narwhal_ui_rebuild_popup_abi',
 'narwhal_ui_rebuild_popup_call',
 'narwhal_ui_rebuild_popup_create',
 'narwhal_ui_rebuild_popup_destroy',
 'narwhal_ui_report_panel_abi',
 'narwhal_ui_report_panel_chip_rows_v1',
 'narwhal_ui_report_panel_interact_v1',
 'narwhal_ui_report_panel_layout_v1',
 'narwhal_ui_report_panel_text_op_v1',
 'narwhal_ui_right_dock_abi',
 'narwhal_ui_right_dock_hit',
 'narwhal_ui_right_dock_layout',
 'narwhal_ui_route_abi',
 'narwhal_ui_route_console',
 'narwhal_ui_scale_compute',
 'narwhal_ui_selection_drag_eval_v1',
 'narwhal_ui_selection_gesture_abi',
 'narwhal_ui_sidebar_layout_abi',
 'narwhal_ui_sidebar_layout_query',
 'narwhal_ui_snap_marker_abi',
 'narwhal_ui_snap_marker_build',
 'narwhal_ui_statusbar_abi',
 'narwhal_ui_statusbar_eval',
 'narwhal_ui_sweep_marker_abi',
 'narwhal_ui_sweep_marker_create',
 'narwhal_ui_sweep_marker_destroy',
 'narwhal_ui_sweep_marker_hit',
 'narwhal_ui_sweep_marker_snapshot',
 'narwhal_ui_text_caret_xy',
 'narwhal_ui_text_ellipsize',
 'narwhal_ui_text_index_at',
 'narwhal_ui_text_layout_abi',
 'narwhal_ui_text_metrics_create',
 'narwhal_ui_text_metrics_destroy',
 'narwhal_ui_text_metrics_set_epoch',
 'narwhal_ui_text_metrics_stats',
 'narwhal_ui_text_selection_rects',
 'narwhal_ui_text_word_bounds',
 'narwhal_ui_text_wrap_spans',
 'narwhal_ui_text_wrap_words',
 'narwhal_ui_theme_abi',
 'narwhal_ui_theme_query',
 'narwhal_ui_toolbar_abi',
 'narwhal_ui_toolbar_apply',
 'narwhal_ui_toolbar_hit',
 'narwhal_ui_toolbar_query',
 'narwhal_ui_toolbar_read',
 'narwhal_ui_trim_drag_plan_v1',
 'narwhal_ui_trim_excluded_v1',
 'narwhal_ui_view_cube_abi',
 'narwhal_ui_view_cube_draw',
 'narwhal_ui_view_cube_enabled',
 'narwhal_ui_view_cube_hit',
 'narwhal_ui_view_cube_layout',
 'narwhal_ui_view_cube_set_enabled',
 'narwhal_ui_view_math',
 'narwhal_ui_view_scene_extent',
 'narwhal_ui_viewport_chrome_abi',
 'narwhal_ui_viewport_chrome_apply',
 'narwhal_ui_viewport_chrome_cycle_tab',
 'narwhal_ui_viewport_chrome_hit',
 'narwhal_ui_viewport_chrome_read',
 'narwhal_ui_workspace_bounds')
IDENTITY = {"content_abi": 1, "editor_abi": 1, "popup_abi": 1, "state_bytes": 88,
            "transcript_abi": 1, "transcript_capabilities": 7,
            "transcript_request_bytes": 40, "transcript_reply_bytes": 56, "exports": list(EXPORTS)}


def ui_rpc(ok):
    """Stand-in for the native ui_core_probe transport: admits or refuses."""
    def call(op, **arguments):
        assert op == "ui_core_probe" and set(arguments) == {"library", "environment"}, (op, arguments)
        if ok:
            return dict(IDENTITY)
        raise AuditError("ui-core popup ABI mismatch")
    return call


def put(path, data=b"fixture"):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)
    return path


def source_receipt(directory, library, source=ROOT):
    result = {"inputs": common.inventory(source, "ui_core"), "sha256": common.digest(directory / library)}
    put(directory / common.UI_CORE_SOURCE, json.dumps(result).encode())
    return result


class UiPackaging(unittest.TestCase):
    def test_header_and_mandatory_component_sets(self):
        header = (ROOT / "native/ui_core/narwhal_ui_core.h").read_text()
        self.assertEqual(tuple(sorted(re.findall(r"u?int(?:32|64)_t (narwhal_\w+)\(", header))), EXPORTS)
        self.assertEqual(common.UI_CORE_EXPORTS, EXPORTS)
        self.assertEqual(common.UI_CORE_IDENTITY, IDENTITY)
        self.assertEqual(common.COMPONENTS["ui_core"], (SO,))

    def test_full_source_provenance_and_existing_licenses(self):
        inputs = common.inventory(ROOT, "ui_core")
        for name in ("Cargo.toml", "Cargo.lock", "LICENSE", "narwhal_ui_core.h", "gen_unicode.py",
                     "src/editor.rs", "src/unicode16.rs", "src/popup.rs", "src/popup_ffi.rs",
                     "TRANSCRIPT.md", "transcript_unicode.py", "src/transcript.rs",
                     "src/transcript_ffi.rs", "src/transcript_tests.rs"):
            self.assertEqual(inputs["native/ui_core/" + name], common.digest(ROOT / "native/ui_core" / name))
        self.assertFalse(any("/target/" in name or "__pycache__" in name for name in inputs))
        lock = tomllib.loads((ROOT / "native/ui_core/Cargo.lock").read_text())
        self.assertEqual({p["name"] for p in lock["package"]}, {
            "narwhal_ui_core", "itoa", "memchr", "proc-macro2", "quote", "serde",
            "serde_core", "serde_derive", "serde_json", "syn", "unicode-ident", "zmij"})
        manifest = tomllib.loads((ROOT / "native/ui_core/Cargo.toml").read_text())
        # float_roundtrip: JSON ABIs (print dialog) need exact f64 parsing; no new crate.
        self.assertEqual(manifest.get("dependencies"), {"serde_json": {
            "version": "=1.0.154", "features": ["float_roundtrip"]}})
        self.assertNotIn("dev-dependencies", manifest)
        self.assertEqual((ROOT / "native/ui_core/LICENSE").read_bytes(),
                         (ROOT / "licenses/GPL-3.0-or-later.txt").read_bytes())
        self.assertIn("UNICODE LICENSE V3", (ROOT / "licenses/Native-Rust-Dependencies.txt").read_text())
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for name in inputs:
                put(root / name, (ROOT / name).read_bytes())
            put(root / "native/ui_core/src/popup.rs", b"changed")
            self.assertNotEqual(common.inventory(root, "ui_core"), inputs)

    def test_probe_receipt_must_match_executed_identity(self):
        # The executed probe and identity admission are native (ui_core_probe.rs);
        # this binds the transport: arguments forwarded, refusals become ValueError.
        with patch.object(common._native, "_rpc", return_value=dict(IDENTITY)) as rpc:
            self.assertEqual(common.probe_ui_core(Path(SO), env={"A": "1"}), IDENTITY)
        self.assertEqual(rpc.call_args.args, ("ui_core_probe",))
        self.assertEqual(rpc.call_args.kwargs, {"library": SO, "environment": {"A": "1"}})
        with patch.object(common._native, "_rpc", side_effect=AuditError("ui-core ABI/State88/transcript/export evidence differs")):
            with self.assertRaisesRegex(ValueError, "evidence differs"):
                common.probe_ui_core(Path(SO))

    def test_source_receipt_rejects_stale_missing_linked_and_changed_binary(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            put(root / SO)
            receipt = source_receipt(root, SO)
            self.assertEqual(common.verify_ui_core_source(root, ROOT, SO), receipt)
            for key, value in (("inputs", {}), ("sha256", "0" * 64)):
                put(root / common.UI_CORE_SOURCE, json.dumps(dict(receipt, **{key: value})).encode())
                with self.assertRaises(ValueError):
                    common.verify_ui_core_source(root, ROOT, SO)
            source_receipt(root, SO)
            put(root / SO, b"changed library")
            with self.assertRaises(ValueError):
                common.verify_ui_core_source(root, ROOT, SO)
            for name in (SO, common.UI_CORE_SOURCE):
                put(root / SO)
                source_receipt(root, SO)
                original = (root / name).read_bytes()
                (root / name).unlink()
                with self.assertRaises(ValueError):
                    common.verify_ui_core_source(root, ROOT, SO)
                put(root / "linked", original)
                (root / name).symlink_to(root / "linked")
                with self.assertRaises(ValueError):
                    common.verify_ui_core_source(root, ROOT, SO)
                (root / name).unlink()

    def test_required_sources_cannot_be_omitted_from_rehashed_receipts(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            source, binary = root / "source", root / "binary"
            inputs = common.inventory(ROOT, "ui_core")
            for name in inputs:
                put(source / name, (ROOT / name).read_bytes())
            put(binary / SO)
            receipt = source_receipt(binary, SO, source)
            self.assertEqual(len(common.UI_CORE_REQUIRED_SOURCE), len(set(common.UI_CORE_REQUIRED_SOURCE)))
            # Derived from the tree, not a pinned count: every top-level crate file is required.
            crate = ROOT / "native/ui_core"
            top = {p.name for p in crate.iterdir() if p.is_file() and not p.name.startswith(".")}
            self.assertLessEqual(top, set(common.UI_CORE_REQUIRED_SOURCE))
            for name in common.UI_CORE_REQUIRED_SOURCE:
                path = source / "native/ui_core" / name
                data = path.read_bytes()
                path.unlink()
                damaged = copy.deepcopy(receipt)
                del damaged["inputs"]["native/ui_core/" + name]
                put(binary / common.UI_CORE_SOURCE, json.dumps(damaged).encode())
                with self.subTest(source=name), self.assertRaisesRegex(ValueError, "missing ui-core source"):
                    common.verify_ui_core_source(binary, source, SO)
                path.write_bytes(data)
            put(binary / common.UI_CORE_SOURCE, json.dumps(receipt).encode())
            self.assertEqual(common.verify_ui_core_source(binary, source, SO), receipt)
            # Receipts must not silently omit an added directory through os.walk.
            (source / "native/ui_core/linked").symlink_to(source / "native/ui_core/src", target_is_directory=True)
            with self.assertRaisesRegex(ValueError, "symlinked ui-core source"):
                common.verify_ui_core_source(binary, source, SO)

    def test_linux_build_stages_source_bound_receipt_without_building(self):
        tree = ast.parse(textwrap.dedent(inspect.getsource(common.main)))
        block = next(node for node in ast.walk(tree) if isinstance(node, ast.If)
                     and ast.unparse(node.test) == "not args.test")
        code = compile(ast.Module(body=block.body, type_ignores=[]), "linux-ui-build-staging", "exec")
        with tempfile.TemporaryDirectory() as directory:
            out = Path(directory)
            target = out / "target"
            put(target / "release" / SO)
            before = common.inventory(ROOT, "ui_core")
            exec(code, dict(vars(common), args=types.SimpleNamespace(crate="ui_core"),
                            out=out, target=target, before=before))
            self.assertEqual(common.verify_ui_core_source(out / "bin", ROOT, SO)["inputs"], before)

    def test_mandatory_orchestrator_calls(self):
        sources = {
            common.main: ('if args.crate == "ui_core":', 'out / "bin" / UI_CORE_SOURCE', '"inputs": before'),
        }
        for function, markers in sources.items():
            source = inspect.getsource(function)
            for marker in markers:
                self.assertIn(marker, source)


def mutation_checks():
    """Re-break real packaging functions/contracts in memory and demand RED."""
    def changed(function, old, new):
        source = textwrap.dedent(inspect.getsource(function))
        if old not in source:
            raise AssertionError(f"mutation anchor absent: {function.__name__}: {old}")
        namespace = dict(function.__globals__)
        exec(compile(source.replace(old, new, 1), "ui-packaging-mutant", "exec"), namespace)
        compiled = namespace[function.__name__]
        mutant = types.FunctionType(compiled.__code__, function.__globals__, function.__name__, compiled.__defaults__)
        mutant.__kwdefaults__ = compiled.__kwdefaults__
        return mutant
    mutants = [
        (common, "UI_CORE_EXPORTS", EXPORTS[:4], "test_header_and_mandatory_component_sets"),
        (common, "COMPONENTS", {k: v for k, v in common.COMPONENTS.items() if k != "ui_core"}, "test_header_and_mandatory_component_sets"),
        (common, "probe_ui_core", changed(common.probe_ui_core, "raise ValueError(str(error)) from error", "return dict(UI_CORE_IDENTITY)"), "test_probe_receipt_must_match_executed_identity"),
        (common, "verify_ui_core_source", changed(common.verify_ui_core_source, "actual != expected", "False"), "test_source_receipt_rejects_stale_missing_linked_and_changed_binary"),
        (common, "verify_ui_core_source", changed(common.verify_ui_core_source, " or path.is_symlink()", ""), "test_source_receipt_rejects_stale_missing_linked_and_changed_binary"),
    ]
    mutants.append((common, "UI_CORE_REQUIRED_SOURCE", tuple(n for n in common.UI_CORE_REQUIRED_SOURCE if n != "TRANSCRIPT.md"),
                    "test_required_sources_cannot_be_omitted_from_rehashed_receipts"))
    for module, name, mutant, test in mutants:
        with patch.object(module, name, mutant):
            result = unittest.TextTestRunner(stream=io.StringIO()).run(UiPackaging(test))
        if result.wasSuccessful():
            raise AssertionError(f"SURVIVED: {module.__name__}.{name}: {test}")
        restored = unittest.TextTestRunner(stream=io.StringIO()).run(UiPackaging(test))
        if not restored.wasSuccessful():
            raise AssertionError(f"restored control failed: {test}")
        print(f"mutation RED / restored GREEN: {module.__name__}.{name}: {test}")
    print(f"{len(mutants)}/{len(mutants)} UI packaging mutations rejected; production objects restored")


if __name__ == "__main__":
    result = unittest.TextTestRunner(verbosity=2).run(unittest.defaultTestLoader.loadTestsFromTestCase(UiPackaging))
    if not result.wasSuccessful():
        raise SystemExit(1)
    mutation_checks()
    result = unittest.TextTestRunner(verbosity=1).run(unittest.defaultTestLoader.loadTestsFromTestCase(UiPackaging))
    raise SystemExit(0 if result.wasSuccessful() else 1)
