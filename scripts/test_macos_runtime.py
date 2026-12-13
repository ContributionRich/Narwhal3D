#!/usr/bin/env python3
"""Focused host tests of build orchestration; not macOS runtime acceptance."""
import importlib.util
from pathlib import Path
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location("runtime", Path(__file__).with_name("build_macos_runtime.py"))
runtime = importlib.util.module_from_spec(spec)
spec.loader.exec_module(runtime)
nspec = importlib.util.spec_from_file_location("native", Path(__file__).with_name("build_macos_native.py"))
native = importlib.util.module_from_spec(nspec)
nspec.loader.exec_module(native)


class RuntimeTests(unittest.TestCase):
    def test_partial_native_results_cannot_pass_the_release_gate(self):
        receipts = {name: {} for names in native.COMPONENTS.values() for name in names}
        native.require_components(receipts, {})
        with self.assertRaises(ValueError):
            native.require_components(receipts, {"converter_supervisor": "failed memory limit"})
        for filename in ("libnarwhal_worker_policy.dylib", "libnarwhal_application_core.dylib",
                         "libnarwhal_ui_core.dylib"):
            with self.subTest(missing=filename):
                incomplete = dict(receipts)
                del incomplete[filename]
                with self.assertRaises(ValueError):
                    native.require_components(incomplete, {})

    def test_native_tests_use_short_socket_paths_and_pinned_geometry(self):
        env = native.build_environment(Path("/work"), Path("/occt"), Path("/libs"), Path("/tmp/nw-test"))
        self.assertEqual(env["TMPDIR"], "/tmp/nw-test")
        self.assertEqual(env["MACOSX_DEPLOYMENT_TARGET"], "14.0")
        self.assertEqual(env["NARWHAL_OCCT_SOURCE_DIR"], "/occt")
        self.assertEqual(env["DYLD_LIBRARY_PATH"], "/libs")

    def test_mac_helpers_include_all_thirteen_current_components(self):
        actual = {name for names in native.COMPONENTS.values() for name in names}
        self.assertEqual(actual, {
            "libnarwhal_pure_core.dylib", "libnarwhal_selection_core.dylib",
            "libnarwhal_cdr_core.dylib", "libnarwhal_platform_core.dylib",
            "libnarwhal_geometry_core.dylib", "libnarwhal_automation.dylib",
            "libnarwhal_application_core.dylib", "libnarwhal_ui_core.dylib",
            "narwhal-document-core", "narwhal-converter-supervisor",
            "libnarwhal_worker_policy.dylib", "narwhal-automation", "narwhal-welcome",
        })

    def test_public_source_keeps_worker_policy_and_mac_qualification_tools(self):
        import sys
        with patch.object(sys, "path", [str(Path(__file__).parent), *sys.path]):
            import source_tools as public
        required = {"native/converter_supervisor/src/lib.rs", "scripts/accept_macos_release.py",
                    "scripts/smoke_macos_launcher.py", "scripts/repack_macos_bytecode.py",
                    "spike/macos_containment/test_bytecode.py"}
        self.assertTrue(required <= set(public.public_files()))

    def test_inventory_diagnostics_include_bytecode_and_changed_content(self):
        import sys
        with patch.object(sys, "path", [str(Path(__file__).parent), *sys.path]):
            import assemble_macos_release as assemble
        before = [{"path": "keep", "sha256": "a"}, {"path": "gone", "sha256": "b"}]
        after = [{"path": "keep", "sha256": "c"}, {"path": "__pycache__/module.pyc", "sha256": "d"}]
        self.assertEqual(assemble.inventory_changes(before, after), {
            "added": ["__pycache__/module.pyc"], "removed": ["gone"], "changed": ["keep"]})
        self.assertEqual(assemble.inventory_changes(before, list(reversed(before))), {
            "added": [], "removed": [], "changed": []})

    def test_repack_rejects_non_mac_before_touching_input(self):
        import sys
        with patch.object(sys, "path", [str(Path(__file__).parent), *sys.path]):
            import repack_macos_bytecode as repack
        with patch.object(sys, "argv", ["repack", "--dmg", "/unused.dmg", "--output", "/unused", "--expected-source", "test"]), \
             patch.object(repack.platform, "system", return_value="Linux"), patch.object(repack, "run") as run:
            with self.assertRaises(SystemExit):
                repack.main()
            run.assert_not_called()

    def test_only_explicit_corel_deferral_is_accepted(self):
        self.assertEqual(set(native.UNAVAILABLE_COMPONENTS), {"cdr_multiversion"})
        self.assertNotIn("cdr_multiversion", native.COMPONENTS)
        self.assertIn("libnarwhal_worker_policy.dylib", native.COMPONENTS["converter_supervisor"])

    def test_xcode_requirement_is_checked_before_expensive_work(self):
        runtime.require_xcode("Xcode 16.2\nBuild version 16C5032a")
        for bad in ("Xcode 15.4\nBuild version 15F31d", "unknown"):
            with self.assertRaises(ValueError):
                runtime.require_xcode(bad)

    def test_authoritative_remote_includes_the_required_lfs_store(self):
        self.assertEqual(runtime.BLENDER_REMOTE, "https://projects.blender.org/blender/blender.git")

    def test_every_runtime_input_is_bound_and_missing_inputs_refused(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            inputs = root / "blender_patches"
            inputs.mkdir()
            for name in runtime.PATCHES:
                (inputs / name).write_text(name)
            before = runtime.inputs(root)
            self.assertEqual(len(before), 8)
            artwork = inputs / "narwhal3d_window_icons.json"
            artwork.write_text("changed artwork")
            self.assertNotEqual(before, runtime.inputs(root))
            artwork.unlink()
            with self.assertRaises(ValueError):
                runtime.inputs(root)
            artwork.symlink_to(inputs / "narwhal3d_app_icon.svg")
            with self.assertRaises(ValueError):
                runtime.inputs(root)

    def test_every_patch_runs_with_its_correct_source_contract(self):
        calls = []
        rust_calls = []
        def module(spec):
            name = Path(spec.origin).name
            obj = SimpleNamespace()
            obj.apply = lambda *args: calls.append((name, args))
            obj.main = lambda: calls.append((name, (obj.SRC,)))
            return obj
        def spec(name, path):
            return SimpleNamespace(origin=str(path), loader=SimpleNamespace(exec_module=lambda _: None))
        def boundary(root, source):
            calls.append(("boundary_wire_patcher.rs", (str(source / "source/blender"),)))
        with patch.object(runtime.importlib.util, "spec_from_file_location", spec), \
             patch.object(runtime.importlib.util, "module_from_spec", module), \
             patch.object(runtime, "patch_boundary_wires", boundary), \
             patch.object(runtime, "run", side_effect=lambda *a, **kw: rust_calls.append(a)):
            runtime.patch(Path("/source"), Path("/runtime"))
        self.assertEqual([name for name, _ in calls], list(runtime.PATCHES[:4]))
        self.assertEqual(calls[0][1], ("/runtime", "/source/blender_patches/narwhal3d_app_icon.svg"))
        for _, args in calls[1:4]:
            self.assertEqual(args, ("/runtime/source/blender",))
        self.assertEqual(len(rust_calls), 4)
        self.assertEqual(rust_calls[0][:3], ("rustc", "--edition", "2024"))
        self.assertTrue(rust_calls[0][3].endswith("apply_statusbar_height.rs"))
        self.assertEqual(rust_calls[1][1], str(Path("/runtime/source/blender")))
        self.assertEqual(rust_calls[2][:3], ("rustc", "--edition", "2024"))
        self.assertTrue(rust_calls[2][3].endswith("apply_window_overlay.rs"))
        self.assertEqual(rust_calls[3][1], str(Path("/runtime/source/blender")))

    def test_native_host_is_required_before_any_work(self):
        with patch("sys.argv", ["build", "--work", "/unused"]), \
             patch.object(runtime.platform, "system", return_value="Linux"), \
             patch.object(runtime, "run") as run:
            with self.assertRaises(SystemExit):
                runtime.main()
            run.assert_not_called()


if __name__ == "__main__":
    unittest.main()
