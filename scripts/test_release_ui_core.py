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
import build_macos_native as mac_build
import assemble_macos_release as mac
from source_tools import AuditError
from check_pure_core import PURE_CORE_PARSE_IDENTITY

ROOT = Path(__file__).resolve().parents[1]
SO, DYLIB, DLL = "libnarwhal_ui_core.so", "libnarwhal_ui_core.dylib", "narwhal_ui_core.dll"
EXPORTS = ('narwhal_editor_abi',
 'narwhal_editor_close',
 'narwhal_editor_edit',
 'narwhal_editor_read',
 'narwhal_popup_abi',
 'narwhal_popup_apply',
 'narwhal_popup_destroy',
 'narwhal_popup_guards',
 'narwhal_popup_hit',
 'narwhal_popup_panel',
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
 'narwhal_ui_click_policy_v1',
 'narwhal_ui_cmdbar_abi',
 'narwhal_ui_cmdbar_apply',
 'narwhal_ui_cmdbar_hit',
 'narwhal_ui_cmdbar_read',
 'narwhal_ui_color_convert',
 'narwhal_ui_completion_abi',
 'narwhal_ui_completion_apply',
 'narwhal_ui_completion_hit',
 'narwhal_ui_completion_read',
 'narwhal_ui_content_abi',
 'narwhal_ui_content_read',
 'narwhal_ui_curve_pass_abi',
 'narwhal_ui_curve_pass_call',
 'narwhal_ui_curve_pass_create',
 'narwhal_ui_curve_pass_destroy',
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
 'narwhal_ui_rebuild_popup_abi',
 'narwhal_ui_rebuild_popup_call',
 'narwhal_ui_rebuild_popup_create',
 'narwhal_ui_rebuild_popup_destroy',
 'narwhal_ui_report_panel_abi',
 'narwhal_ui_report_panel_chip_rows_v1',
 'narwhal_ui_report_panel_interact_v1',
 'narwhal_ui_report_panel_layout_v1',
 'narwhal_ui_report_panel_text_op_v1',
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
 'narwhal_ui_text_index_at',
 'narwhal_ui_text_layout_abi',
 'narwhal_ui_text_metrics_create',
 'narwhal_ui_text_metrics_destroy',
 'narwhal_ui_text_metrics_set_epoch',
 'narwhal_ui_text_metrics_stats',
 'narwhal_ui_text_selection_rects',
 'narwhal_ui_text_wrap_spans',
 'narwhal_ui_theme_abi',
 'narwhal_ui_theme_query',
 'narwhal_ui_toolbar_abi',
 'narwhal_ui_toolbar_apply',
 'narwhal_ui_toolbar_hit',
 'narwhal_ui_toolbar_query',
 'narwhal_ui_toolbar_read',
 'narwhal_ui_trim_drag_plan_v1',
 'narwhal_ui_trim_excluded_v1',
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


def pe_fixture(editor=1, popup=1, missing=(), unknown=False, transcript=1, capabilities=7, content=1, cmdbar=1, completion=1, text_layout=1, keymap_policy=1, theme=1, curve_pass=1, grid_render=1, sidebar_layout=1, library_panel=1, ai_panel=1, statusbar=1, nav=1, toolbar=1, viewport_chrome=1, object_properties=1, grid_settings=1, orbit_pivot=1, rebuild_popup=1, report_panel=1, snap_marker=1, picture_ghost=1, preview_pass=1, grip_visibility=1, hover_highlight=1, sweep_marker=1, popup_paint=1, selection_gesture=1, layers_panel=1, pointer=1):
    """Synthetic mapped PE32+ with distinct, nonoverlapping export tables/code.

    The table layout is sized from the export list, so adding exports never needs a
    hand-edited capacity: name pointers, functions and ordinals follow the directory,
    then 64-byte names, 16-byte code stubs and the import directory."""
    symbols = [name for name in EXPORTS if name not in missing]
    assert symbols and max(map(len, symbols)) < 0x40
    count = len(symbols)
    align = lambda value: (value + 0xff) & ~0xff
    names_rva, functions_rva = 0x1040, 0x1040 + 4 * count
    ordinals_rva = functions_rva + 4 * count
    strings_rva = align(ordinals_rva + 2 * count)
    export_end = strings_rva + 0x40 * count
    code_rva = align(export_end + 0x100)
    import_rva = align(code_rva + 0x10 * count + 0x100)
    section_size = align(import_rva + 0x100 - 0x1000) + 0x200
    data = bytearray(0x200 + section_size)
    data[:2] = b"MZ"
    struct.pack_into("<I", data, 0x3c, 0x80)
    data[0x80:0x84] = b"PE\0\0"
    struct.pack_into("<HHIIIHH", data, 0x84, 0x8664, 1, 0, 0, 0, 240, 0x2002)
    struct.pack_into("<H", data, 0x98, 0x20b)
    struct.pack_into("<I", data, 0x98 + 60, 0x200)
    struct.pack_into("<IIII", data, 0x98 + 112, 0x1000, export_end - 0x1000, import_rva, 40)
    struct.pack_into("<IIII", data, 0x188 + 8, section_size, 0x1000, section_size, 0x200)
    def at(rva):
        return rva - 0x1000 + 0x200
    struct.pack_into("<IIIII", data, at(0x1000) + 20, count, count, functions_rva, names_rva, ordinals_rva)
    for i, symbol in enumerate(symbols):
        name_rva, function_rva = strings_rva + i * 0x40, code_rva + i * 0x10
        struct.pack_into("<I", data, at(names_rva) + 4 * i, name_rva)
        struct.pack_into("<I", data, at(functions_rva) + 4 * i, function_rva)
        struct.pack_into("<H", data, at(ordinals_rva) + 2 * i, i)
        name = symbol.encode() + b"\0"
        data[at(name_rva):at(name_rva) + len(name)] = name
        value = {"narwhal_popup_abi": popup, "narwhal_transcript_abi": transcript,
                 "narwhal_transcript_capabilities": capabilities, "narwhal_ui_cmdbar_abi": cmdbar,
                 "narwhal_ui_completion_abi": completion, "narwhal_ui_nav_abi": nav,
                 "narwhal_ui_content_abi": content, "narwhal_ui_keymap_policy_abi": keymap_policy,
                 "narwhal_ui_curve_pass_abi": curve_pass, "narwhal_ui_grid_render_abi": grid_render,
                 "narwhal_ui_sidebar_layout_abi": sidebar_layout, "narwhal_ui_library_panel_abi": library_panel,
                 "narwhal_ui_statusbar_abi": statusbar,
                 "narwhal_ui_object_properties_abi": object_properties,
                 "narwhal_ui_grid_settings_abi": grid_settings,
                 "narwhal_ui_orbit_pivot_abi": orbit_pivot,
                 "narwhal_ui_rebuild_popup_abi": rebuild_popup,
                 "narwhal_ui_report_panel_abi": report_panel,
                 "narwhal_ui_snap_marker_abi": snap_marker,
                 "narwhal_ui_picture_ghost_abi": picture_ghost,
                 "narwhal_ui_preview_pass_abi": preview_pass,
                 "narwhal_ui_grip_visibility_abi": grip_visibility,
                 "narwhal_ui_hover_highlight_abi": hover_highlight,
                 "narwhal_ui_sweep_marker_abi": sweep_marker,
                 "narwhal_ui_popup_paint_abi": popup_paint,
                 "narwhal_ui_text_layout_abi": text_layout,
                 "narwhal_ui_theme_abi": theme, "narwhal_ui_ai_panel_abi": ai_panel, "narwhal_ui_toolbar_abi": toolbar, "narwhal_ui_viewport_chrome_abi": viewport_chrome,
                 "narwhal_ui_selection_gesture_abi": selection_gesture,
                 "narwhal_ui_layers_panel_abi": layers_panel,
                 "narwhal_ui_pointer_abi": pointer}.get(symbol, editor)
        data[at(function_rva):at(function_rva) + 6] = b"\xb8" + struct.pack("<I", value) + b"\xc3"
        if unknown and symbol == "narwhal_popup_abi":
            data[at(function_rva)] = 0x90
    struct.pack_into("<IIIII", data, at(import_rva), import_rva + 0x40, 0, 0, import_rva + 0x80, import_rva + 0x40)
    struct.pack_into("<QQ", data, at(import_rva + 0x40), import_rva + 0xa0, 0)
    for rva, value in ((import_rva + 0x80, b"KERNEL32.dll\0"), (import_rva + 0xa2, b"Sleep\0")):
        data[at(rva):at(rva) + len(value)] = value
    return bytes(data)


def put(path, data=b"fixture"):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)
    return path


def source_receipt(directory, library, source=ROOT):
    result = {"inputs": common.inventory(source, "ui_core"), "sha256": common.digest(directory / library)}
    put(directory / common.UI_CORE_SOURCE, json.dumps(result).encode())
    return result


def windows_driver():
    text = (ROOT / "scripts/build_windows_preview.ps1").read_text()
    return next(block for block in re.findall(r"@'\n(.*?)\n'@", text, re.S)
                if 'inputs = inventory(source, "ui_core")' in block)


class UiPackaging(unittest.TestCase):
    def test_header_and_mandatory_component_sets(self):
        header = (ROOT / "native/ui_core/narwhal_ui_core.h").read_text()
        self.assertEqual(tuple(sorted(re.findall(r"uint(?:32|64)_t (narwhal_\w+)\(", header))), EXPORTS)
        self.assertEqual(common.UI_CORE_EXPORTS, EXPORTS)
        self.assertEqual(common.UI_CORE_IDENTITY, IDENTITY)
        self.assertEqual(common.COMPONENTS["ui_core"], (SO,))
        self.assertEqual(mac_build.COMPONENTS["ui_core"], (DYLIB,))

    def test_required_host_sources_and_retired_data_fixture(self):
        """Hostloader + the three native host_ui31 files are required public
        sources; the retired 75 KB Python DATA fixture is removed from the
        public test set."""
        import source_tools as public

        test_files = set(public.TEST_FILES)
        native_files = set(public.NATIVE_FILES)

        # Hostloader must be registered in the public TEST_FILES.
        self.assertIn("spike/ui_golden_data.py", test_files)
        self.assertTrue((ROOT / "spike" / "ui_golden_data.py").is_file())

        # All three native host_ui31 files must be in the public NATIVE_FILES.
        for name in (
            "native/ui_core/tests/host_ui31_integrity.rs",
            "native/ui_core/tests/data/host_ui31.json",
            "native/ui_core/tests/data/host_ui31.provenance.json",
        ):
            self.assertIn(name, native_files)
            self.assertTrue((ROOT / name).is_file())

        # The retired Python DATA fixture must NOT be in the public test set.
        self.assertNotIn("spike/test_ui_core_golden.py", test_files)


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
        self.assertEqual(manifest.get("dependencies"), {"serde_json": "=1.0.154"})
        self.assertNotIn("dev-dependencies", manifest)
        self.assertEqual((ROOT / "native/ui_core/LICENSE").read_bytes(),
                         (ROOT / "licenses/GPL-3.0-or-later.txt").read_bytes())
        self.assertIn("UNICODE LICENSE V3", (ROOT / "licenses/Native-Rust-Dependencies.txt").read_text())
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for name in inputs:
                put(root / name, (ROOT / name).read_bytes())
            put(root / "launch/narwhal3d.png")
            self.assertEqual({k: v for k, v in mac_build.source_inputs(root).items()
                              if k.startswith("native/ui_core/")}, inputs)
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


    def test_macos_both_slots_probe_and_component_omission(self):
        receipts = {name: {} for names in mac_build.COMPONENTS.values() for name in names}
        mac_build.require_components(receipts, {})
        del receipts[DYLIB]
        with self.assertRaises(ValueError):
            mac_build.require_components(receipts, {})
        with tempfile.TemporaryDirectory() as directory:
            app = Path(directory)
            native = app / "runtime/macos-arm64/bin"
            put(native / DYLIB)
            for name in ("GPL-3.0-or-later.txt", "Native-Rust-Dependencies.txt"):
                put(app / "licenses" / name)
            mac.stage_ui_core(native, app)
            adjacent = app / "narwhal3d/native" / DYLIB
            with patch.object(common._native, "_rpc", side_effect=ui_rpc(True)) as load:
                self.assertEqual(mac.verify_ui_core(app, Path("bundled-python")), IDENTITY)
                self.assertEqual(load.call_args.kwargs["library"], str(adjacent))
            with patch.object(common._native, "_rpc", side_effect=ui_rpc(False)):
                with self.assertRaises(ValueError):
                    mac.verify_ui_core(app, Path("bundled-python"))
            for path in (native / DYLIB, adjacent, app / "licenses/GPL-3.0-or-later.txt"):
                data = path.read_bytes()
                path.unlink()
                with self.assertRaises(ValueError):
                    mac.verify_ui_core(app, Path("bundled-python"))
                path.write_bytes(data)
            adjacent.write_bytes(b"stale")
            with patch.object(mac, "probe_ui_core", return_value=IDENTITY) as probe:
                with self.assertRaises(ValueError):
                    mac.verify_ui_core(app, Path("bundled-python"))
                probe.assert_not_called()
            (native / DYLIB).unlink()
            with self.assertRaises(ValueError):
                mac.stage_ui_core(native, app)

    def test_macos_reuse_requires_source_hashes_and_actual_ui_qualification(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            source, output = root / "source", root / "output"
            put(source / "launch/narwhal3d.png")
            put(source / "native/ui_core/src/popup.rs")
            components = {}
            for names in mac_build.COMPONENTS.values():
                for name in names:
                    path = put(output / "bin" / name)
                    components[name] = {"architecture": "arm64", "sha256": common.digest(path)}
            occt = put(output / "bin/occt/fixture.dylib")
            receipt = {"source_inputs": mac_build.source_inputs(source), "components": components,
                       "unavailable_components": mac_build.UNAVAILABLE_COMPONENTS,
                       "occt_source": mac_build.OCCT, "occt_wheel_sha256": mac_build.WHEEL_SHA,
                       "pure_core_parser": PURE_CORE_PARSE_IDENTITY,
                       "occt_libraries": {occt.name: common.digest(occt)}, "ui_core": IDENTITY}
            path = output / "native-build.json"
            with patch.object(mac_build, "probe_pure_core_parser", return_value=PURE_CORE_PARSE_IDENTITY), \
                 patch.object(common._native, "_rpc", side_effect=ui_rpc(True)):
                put(path, json.dumps(receipt).encode())
                self.assertTrue(mac_build.reuse_output(source, output))
                for key in ("ui_core", "source_inputs"):
                    damaged = dict(receipt)
                    del damaged[key]
                    put(path, json.dumps(damaged).encode())
                    self.assertFalse(mac_build.reuse_output(source, output))
                put(path, json.dumps(receipt).encode())
            with patch.object(common._native, "_rpc", side_effect=ui_rpc(False)):
                self.assertFalse(mac_build.reuse_output(source, output))

    def test_windows_embedded_driver_before_after_and_packaged_probe(self):
        code = compile(windows_driver(), "windows-ui-source-driver", "exec")
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            source = root / "source"
            for name in common.inventory(ROOT, "ui_core"):
                put(source / name, (ROOT / name).read_bytes())
            snapshot = root / "before.json"
            runtime = put(root / "app/runtime/windows-x86_64/bin" / DLL, pe_fixture())
            adjacent = put(root / "app/narwhal3d/native" / DLL, runtime.read_bytes())
            def execute(mode):
                with patch.object(sys, "argv", ["driver", str(source), mode, str(snapshot), str(runtime)]):
                    exec(code, {})
            with patch.object(common._native, "_rpc", side_effect=ui_rpc(True)) as load:
                execute("before")
                execute("after")
                common.verify_ui_core_source(runtime.parent, source, DLL)
                execute("verify")
                self.assertEqual(load.call_args.kwargs["library"], str(adjacent))
                put(source / "native/ui_core/src/popup.rs", b"source changed")
                with self.assertRaises(SystemExit):
                    execute("after")
                with self.assertRaises(ValueError):
                    execute("verify")
            with patch.object(common._native, "_rpc", side_effect=ui_rpc(False)):
                execute("before")
                with self.assertRaises(ValueError):
                    execute("after")

    def test_mandatory_orchestrator_calls_and_windows_build_stage(self):
        sources = {
            mac.main: ("stage_ui_core(native_bin, app)", "ui_core = verify_ui_core(app, python)",
                       "verify_ui_core(mounted_app /", 'native_receipt.get("ui_core") != UI_CORE_IDENTITY', '"ui_core": ui_core'),
            mac_build.main: ('probe_ui_core(bin_dir / "libnarwhal_ui_core.dylib")', '"ui_core": ui_core'),
            mac_build.reuse_output: ('receipt.get("ui_core") != probe_ui_core(',),
            common.main: ('if args.crate == "ui_core":', 'out / "bin" / UI_CORE_SOURCE', '"inputs": before'),
        }
        for function, markers in sources.items():
            source = inspect.getsource(function)
            for marker in markers:
                self.assertIn(marker, source)
        text = (ROOT / "scripts/build_windows_preview.ps1").read_text()
        self.assertRegex(text, r'foreach \(\$Crate in @\([^\n]*"ui_core"\)\)')
        for marker in ('@("ui_core", "narwhal_ui_core.dll")',
                       "'before', $UiInputsPath", "'after', $UiInputsPath, $UiCoreTarget",
                       'Copy-Item -LiteralPath $UiCoreTarget -Destination (Join-Path $AdjacentNativeDirectory "narwhal_ui_core.dll")',
                       "Run-Native $RuntimePythonPath @('-I', '-B', $UiInputsDriver",
                       "'verify', $UiInputsPath, $UiCoreTarget"):
            self.assertIn(marker, text)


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
        (mac_build, "COMPONENTS", {k: v for k, v in mac_build.COMPONENTS.items() if k != "ui_core"}, "test_header_and_mandatory_component_sets"),
        (common, "probe_ui_core", changed(common.probe_ui_core, "raise ValueError(str(error)) from error", "return dict(UI_CORE_IDENTITY)"), "test_probe_receipt_must_match_executed_identity"),
        (common, "verify_ui_core_source", changed(common.verify_ui_core_source, "actual != expected", "False"), "test_source_receipt_rejects_stale_missing_linked_and_changed_binary"),
        (common, "verify_ui_core_source", changed(common.verify_ui_core_source, " or path.is_symlink()", ""), "test_source_receipt_rejects_stale_missing_linked_and_changed_binary"),
        (mac, "stage_ui_core", lambda *args: None, "test_macos_both_slots_probe_and_component_omission"),
        (mac, "verify_ui_core", changed(mac.verify_ui_core, "sha(library) != sha(adjacent)", "False"), "test_macos_both_slots_probe_and_component_omission"),
        (mac_build, "reuse_output", changed(mac_build.reuse_output,
            'receipt.get("ui_core") != probe_ui_core(output / "bin/libnarwhal_ui_core.dylib")', "False"),
            "test_macos_reuse_requires_source_hashes_and_actual_ui_qualification"),
    ]
    mutants.append((common, "UI_CORE_REQUIRED_SOURCE", tuple(n for n in common.UI_CORE_REQUIRED_SOURCE if n != "TRANSCRIPT.md"),
                    "test_required_sources_cannot_be_omitted_from_rehashed_receipts"))
    # Omission mutations for the new hostloader / native host_ui31 guards.
    import source_tools as _pub
    mutants.append(
        (_pub, "TEST_FILES", tuple(n for n in _pub.TEST_FILES if n != "spike/ui_golden_data.py"),
         "test_required_host_sources_and_retired_data_fixture"))
    mutants.append(
        (_pub, "NATIVE_FILES", tuple(n for n in _pub.NATIVE_FILES if n != "native/ui_core/tests/host_ui31_integrity.rs"),
         "test_required_host_sources_and_retired_data_fixture"))
    mutants.append(
        (_pub, "NATIVE_FILES", tuple(n for n in _pub.NATIVE_FILES if n != "native/ui_core/tests/data/host_ui31.json"),
         "test_required_host_sources_and_retired_data_fixture"))
    mutants.append(
        (_pub, "NATIVE_FILES", tuple(n for n in _pub.NATIVE_FILES if n != "native/ui_core/tests/data/host_ui31.provenance.json"),
         "test_required_host_sources_and_retired_data_fixture"))
    driver = windows_driver()
    for old, new in (("if json.loads(snapshot.read_text()) != inputs:", "if False:"),
                     ("probe_ui_core(library)", "pass"),
                     ('"sha256": digest(library)', '"sha256": "0" * 64')):
        if driver.count(old) != 1:
            raise AssertionError("ambiguous Windows driver mutation")
        mutant_driver = driver.replace(old, new, 1)
        mutants.append((sys.modules[__name__], "windows_driver", lambda text=mutant_driver: text,
                        "test_windows_embedded_driver_before_after_and_packaged_probe"))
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
