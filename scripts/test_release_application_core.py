#!/usr/bin/env python3
"""Host-only metadata/history-core packaging gates; no native build or OS acceptance.

Python tests existing packaging orchestration. Binary parsing uses a synthetic PE,
not a product DLL. Mutants run in memory so other agents never see broken files.
"""
import ast
import ctypes
import inspect
import io
import linecache
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import textwrap
import tomllib
import types
import unittest
from unittest.mock import patch

import build_linux_native as linux_build
import build_macos_native as mac_build
import assemble_macos_release as mac

ROOT = Path(__file__).resolve().parents[1]
SO = "libnarwhal_application_core.so"
DYLIB = "libnarwhal_application_core.dylib"
DLL = "narwhal_application_core.dll"
LICENSE = "application_core-OPENNURBS.txt"


EXPORTS = ("narwhal_history_abi", "narwhal_history_json",
           "narwhal_session_abi", "narwhal_session_json")
JOB_EXPORTS = ("narwhal_load_jobs_abi", "narwhal_load_jobs_json",
               "narwhal_save_jobs_abi", "narwhal_save_jobs_json",
               "narwhal_runtime_hash_abi", "narwhal_runtime_hash_file_v1",
               "narwhal_clipboard_envelope_abi", "narwhal_clipboard_envelope_json",
               "narwhal_recent_files_abi", "narwhal_recent_files_json")
COMMAND_EXPORTS = ("nc_abi_version", "nc_session_count", "nc_session_create",
                   "nc_session_destroy", "nc_session_feed", "nc_session_resolve",
                   "nc_session_claim", "nc_session_effect_names", "nc_session_effect_points",
                   "nc_session_polygon_state", "nc_session_set_cylinder_sticky",
                   "nc_session_preview_points",
                   # Command catalog (#204): exports 10-14.
                   "nc_catalog_configure", "nc_catalog_count", "nc_catalog_entry",
                   "nc_catalog_resolve", "nc_catalog_alias",
                   # Command controller (#206): exports 15-16.
                   "nc_controller_begin", "nc_controller_report",
                   # Selection family (#223): exports 17-18.
                   "nc_selection_compute", "nc_selection_report")
REGISTRY_EXPORTS = ("narwhal_object_observation_abi", "narwhal_object_registry_abi",
                    "narwhal_object_registry_json", "narwhal_object_registry_observe")
# Historical Windows exports plus required additive load/save job exports; synthetic PE qualification only.


def fake_library(abi=1, history_abi=1, missing=(), runtime_hash_abi=1, clipboard_envelope_abi=1):
    library = types.SimpleNamespace(narwhal_session_abi=lambda: abi,
                                    narwhal_session_json=lambda: None,
                                    narwhal_history_abi=lambda: history_abi,
                                    narwhal_history_json=lambda: None)
    for kind in ("load","save"):
        setattr(library,f"narwhal_{kind}_jobs_abi",lambda:1)
        setattr(library,f"narwhal_{kind}_jobs_json",lambda:None)
    library.narwhal_runtime_hash_abi = lambda: runtime_hash_abi
    library.narwhal_runtime_hash_file_v1 = lambda: None
    library.narwhal_clipboard_envelope_abi = lambda: clipboard_envelope_abi
    library.narwhal_clipboard_envelope_json = lambda: None
    library.narwhal_recent_files_abi = lambda: 1
    library.narwhal_recent_files_json = lambda: None
    for symbol in COMMAND_EXPORTS:
        setattr(library, symbol, lambda: 1)
    for symbol in missing:
        delattr(library, symbol)
    return library


def execute_probe(command, **kwargs):
    """Run only a production embedded Python probe; never invoke a native binary."""
    index = command.index("-c")
    output = io.StringIO()
    with patch.object(sys, "argv", ["-c", *command[index + 2:]]), patch.object(sys, "stdout", output):
        try:
            exec(compile(command[index + 1], "packaging-ctypes-probe", "exec"), {})
        except AttributeError as exc:
            raise subprocess.CalledProcessError(1, command, stderr=str(exc)) from exc
    return types.SimpleNamespace(stdout=output.getvalue())


class ApplicationPackaging(unittest.TestCase):
    def test_mandatory_build_and_package_contracts(self):
        self.assertEqual(linux_build.COMPONENTS["application_core"], (SO,))
        self.assertEqual(mac_build.COMPONENTS["application_core"], (DYLIB,))

    def test_source_inventory_and_locked_licenses(self):
        inputs = linux_build.inventory(ROOT, "application_core")
        for name in ("Cargo.toml", "Cargo.lock", "OPENNURBS_LICENSE", "generate_ordinal.rs", "src/ordinal_map.rs"):
            relative = "native/application_core/" + name
            self.assertEqual(inputs[relative], linux_build.digest(ROOT / relative))
        self.assertFalse(any("/target/" in name for name in inputs))
        # Use a small native tree: don't traverse other agents' compiler outputs.
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for relative in inputs:
                path = root / relative
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes((ROOT / relative).read_bytes())
            (root / "launch").mkdir()
            (root / "launch/narwhal3d.png").write_bytes(b"icon")
            self.assertEqual({k: v for k, v in mac_build.source_inputs(root).items()
                              if k.startswith(("native/application_core/", "native/command_core/",
                                                "native/pure_core/", "native/startup/"))}, inputs)
        self.assertIn("native/command_core/src/engine.rs", inputs)
        self.assertIn("native/pure_core/src/coords_owned.rs", inputs)
        notices = (ROOT / "licenses/Native-Rust-Dependencies.txt").read_text()
        lock = tomllib.loads((ROOT / "native/application_core/Cargo.lock").read_text())
        for crate in lock["package"]:
            if "source" in crate:
                self.assertIn(crate["name"] + " " + crate["version"] + " —", notices)
        table = (ROOT / "native/application_core/src/ordinal_map.rs").read_text()
        self.assertEqual(len(re.findall(r"^    \(0x", table, re.M)), 205)


    def test_command_session_probe_rejects_an_incompatible_library(self):
        # The positive probe runs against the real staged artifact in
        # `source_tools.sh app-gate`; here: a library without nc_* must fail packaging.
        with tempfile.TemporaryDirectory() as directory:
            fake = Path(directory) / SO
            fake.write_bytes(b"not a shared library")
            with self.assertRaisesRegex(ValueError, "command-session admission failed"):
                linux_build.probe_command_session(fake, ROOT)
        self.assertEqual(linux_build.COMMAND_SESSION_EXPECTED,
                         "Location of point object:|2|1|(1.0, 2.0, 3.0)")

    def test_windows_build_probe_drives_a_command_session(self):
        # The Windows packaged probe runs a real Point session (qualified on Windows
        # only by running that build; here: the contract text and its expectation).
        text = (ROOT / "scripts/build_windows_preview.ps1").read_text()
        start = text.index("# Point runs through these exports: drive a real session")
        block = text[start:text.index('raise SystemExit("application-core command-session admission differs")', start)]
        for needle in ("native_command.Session(native_command.COMMAND_POINT", 'feed(native_command.INPUT_TEXT, "1,2,3"',
                       '("Location of point object:", 2, 1, (1.0, 2.0, 3.0))'):
            self.assertIn(needle, block)

    def test_mac_executed_probe_requires_metadata_and_history(self):
        with tempfile.TemporaryDirectory() as directory:
            _, _, app = self.mac_fixture(Path(directory))
            for options in ({}, {"abi": 2}, {"history_abi": 2},
                            {"missing": ("narwhal_history_abi", "narwhal_history_json")},
                            *({"missing": (symbol,)} for symbol in EXPORTS)):
                with self.subTest(options=options), patch.object(ctypes, "CDLL", return_value=fake_library(**options)), \
                     patch.object(mac, "run", side_effect=lambda *args, **kw: execute_probe(args).stdout), \
                     patch.object(linux_build, "probe_command_session", return_value="qualified separately") as command:
                    if options:
                        with self.assertRaises((ValueError, subprocess.CalledProcessError)):
                            mac.verify_application_core(app, Path("python"))
                    else:
                        self.assertEqual(mac.verify_application_core(app, Path("python")), 1)
                        command.assert_called_once_with(app / "narwhal3d/native/libnarwhal_application_core.dylib",
                                                        app, Path("python"))

    def test_mac_receipt_keeps_metadata_and_adds_history_evidence(self):
        tree = ast.parse(textwrap.dedent(inspect.getsource(mac.main)))
        receipt = next(node.value for node in ast.walk(tree) if isinstance(node, ast.Assign)
                       and any(isinstance(t, ast.Name) and t.id == "receipt" for t in node.targets))
        fields = {key.value: value for key, value in zip(receipt.keys, receipt.values)}
        self.assertEqual(ast.unparse(fields["application_core_abi"]), "application_core_abi")
        self.assertEqual(ast.literal_eval(fields["application_core_history_abi"]), 1)
        self.assertEqual(ast.literal_eval(fields["application_core_exports"]), list(EXPORTS))

    def mac_fixture(self, root):
        source, app = root / "source", root / "app"
        native = app / "runtime/macos-arm64/bin"
        native.mkdir(parents=True)
        (native / DYLIB).write_bytes(b"fixture dylib")
        (source / "native/application_core").mkdir(parents=True)
        (source / "native/application_core/OPENNURBS_LICENSE").write_bytes(b"maintained license")
        (app / "licenses").mkdir()
        (app / "licenses/Native-Rust-Dependencies.txt").write_bytes(b"dependency notices")
        mac.stage_application_core(source, native, app)
        return source, native, app

    def test_mac_stage_and_verify_both_slots_license_and_abi(self):
        with tempfile.TemporaryDirectory() as directory:
            source, native, app = self.mac_fixture(Path(directory))
            adjacent = app / "narwhal3d/native" / DYLIB
            self.assertEqual(adjacent.read_bytes(), (native / DYLIB).read_bytes())
            self.assertEqual((app / "licenses" / LICENSE).read_bytes(), b"maintained license")
            with patch.object(mac, "run", return_value="1\n") as run, \
                 patch.object(linux_build, "probe_command_session", return_value="qualified separately"):
                self.assertEqual(mac.verify_application_core(app, Path("python")), 1)
                self.assertEqual(run.call_args.args[-1], str(adjacent))
                for path in (adjacent, native / DYLIB, app / "licenses" / LICENSE,
                             app / "licenses/Native-Rust-Dependencies.txt"):
                    data = path.read_bytes()
                    path.unlink()
                    with self.assertRaises(ValueError):
                        mac.verify_application_core(app, Path("python"))
                    path.write_bytes(data)
                adjacent.write_bytes(b"different dylib")
                with self.assertRaises(ValueError):
                    mac.verify_application_core(app, Path("python"))
                mac.stage_application_core(source, native, app)
            with patch.object(mac, "run", return_value="2\n"), \
                 patch.object(linux_build, "probe_command_session", return_value="qualified separately"):
                with self.assertRaises(ValueError):
                    mac.verify_application_core(app, Path("python"))
            (native / DYLIB).unlink()
            with self.assertRaises(ValueError):
                mac.stage_application_core(source, native, app)

    def test_mac_receipt_omission_is_not_reusable(self):
        records = {name: {} for names in mac_build.COMPONENTS.values() for name in names}
        mac_build.require_components(records, {})
        del records[DYLIB]
        with self.assertRaises(ValueError):
            mac_build.require_components(records, {})

    def test_assembly_calls_are_mandatory(self):
        mac_main = inspect.getsource(mac.main)
        self.assertIn("stage_application_core(source, native_bin, app)", mac_main)
        self.assertIn("application_core_abi = verify_application_core(app, python)", mac_main)
        self.assertIn('verify_application_core(mounted_app / "Contents/Resources/app",', mac_main)


    def test_windows_build_stage_and_executed_probe_contract(self):
        text = (ROOT / "scripts/build_windows_preview.ps1").read_text()
        self.assertIn('"welcome", "application_core"', text)
        self.assertIn('@("application_core", "narwhal_application_core.dll")', text)
        self.assertIn('Copy-Item -LiteralPath $ApplicationCoreTarget -Destination (Join-Path $AdjacentNativeDirectory "narwhal_application_core.dll")', text)
        self.assertIn('native\\application_core\\OPENNURBS_LICENSE', text)
        self.assertIn("'before', $ApplicationInputsPath", text)
        self.assertIn("'after', $ApplicationInputsPath, $ApplicationCoreTarget", text)
        # Execute just the actual embedded ctypes session probe, not Blender/UI code.
        start = text.index('application = ctypes.CDLL(')
        end = text.index('platform = ctypes.WinDLL', start)
        with tempfile.TemporaryDirectory() as directory:
            app = Path(directory)
            native = app / "narwhal3d/native"
            native.mkdir(parents=True)
            runtime = app / "runtime/windows-x86_64/bin"
            runtime.mkdir(parents=True)
            (native / DLL).write_bytes(b"fixture")
            (runtime / DLL).write_bytes(b"fixture")
            for options in ({}, {"abi": 2}, {"history_abi": 2}, {"runtime_hash_abi": 2},
                            {"clipboard_envelope_abi": 2},
                            {"missing": ("narwhal_history_abi", "narwhal_history_json")},
                            *({"missing": (symbol,)} for symbol in EXPORTS + JOB_EXPORTS + COMMAND_EXPORTS)):
                library = fake_library(**options)
                with self.subTest(options=options), patch.object(ctypes, "CDLL", return_value=library):
                    env = dict(ctypes=ctypes, native=native, app=app)
                    if not options:
                        exec(compile(text[start:end], "packaged-session-probe", "exec"), env)
                        self.assertIs(library.narwhal_history_abi.restype, ctypes.c_uint32)
                    else:
                        with self.assertRaises((SystemExit, AttributeError)):
                            exec(compile(text[start:end], "packaged-session-probe", "exec"), env)


def mutation_checks():
    def mutated_function(module, name, old, new):
        source = textwrap.dedent(inspect.getsource(getattr(module, name)))
        if source.count(old) != 1:
            raise AssertionError(f"ambiguous mutation {name}: {old}")
        namespace = dict(vars(module))
        source = source.replace(old, new)
        filename = f"<packaging-mutant-{module.__name__}-{name}-{len(linecache.cache)}>"
        linecache.cache[filename] = (len(source), None, source.splitlines(keepends=True), filename)
        exec(compile(source, filename, "exec"), namespace)
        # Keep live module globals so dependency mocks apply to mutant and control.
        function = types.FunctionType(namespace[name].__code__, vars(module), name,
                                      namespace[name].__defaults__)
        function.__kwdefaults__ = namespace[name].__kwdefaults__
        return patch.object(module, name, function)
    def mutated_windows_driver(old, new):
        path = ROOT / "scripts/build_windows_preview.ps1"
        source = path.read_text()
        if source.count(old) != 1:
            raise AssertionError(f"ambiguous Windows driver mutation: {old}")
        original = Path.read_text
        return patch.object(Path, "read_text", lambda self, *args, **kwargs:
                            source.replace(old, new) if self == path else original(self, *args, **kwargs))

    mutants = [
        ("Windows command-session qualification omitted", mutated_windows_driver(
            "native_command.Session(native_command.COMMAND_POINT", "None(native_command.COMMAND_POINT"),
            "test_windows_build_probe_drives_a_command_session"),
        ("Mac command-session qualification omitted", mutated_function(mac, "verify_application_core",
            "probe_command_session(adjacent, app, python)", "None"),
            "test_mac_executed_probe_requires_metadata_and_history"),
        ("Mac stage omitted", patch.object(mac, "stage_application_core", lambda *args: None), "test_mac_stage_and_verify_both_slots_license_and_abi"),
        ("Mac wrong ABI accepted", mutated_function(mac, "verify_application_core", 'if actual != "1":', "if False:"), "test_mac_stage_and_verify_both_slots_license_and_abi"),
        ("Linux build omitted", patch.object(linux_build, "COMPONENTS", {k: v for k, v in linux_build.COMPONENTS.items() if k != "application_core"}), "test_mandatory_build_and_package_contracts"),
        ("Mac build omitted", patch.object(mac_build, "COMPONENTS", {k: v for k, v in mac_build.COMPONENTS.items() if k != "application_core"}), "test_mandatory_build_and_package_contracts"),
        ("Mac history ABI probe omitted", mutated_function(mac, "verify_application_core",
            'for symbol in ("narwhal_session_abi", "narwhal_history_abi"):',
            'for symbol in ("narwhal_session_abi",):'), "test_mac_executed_probe_requires_metadata_and_history"),
        ("Mac wrong history ABI accepted", mutated_function(mac, "verify_application_core",
            'if actual != "1":', 'if symbol == "narwhal_session_abi" and actual != "1":'), "test_mac_executed_probe_requires_metadata_and_history"),
        ("Mac history JSON export unchecked", mutated_function(mac, "verify_application_core",
            'lib.narwhal_history_json; ', ''), "test_mac_executed_probe_requires_metadata_and_history"),
        ("Mac history receipt omitted", mutated_function(mac, "main",
            '"application_core_history_abi": 1,', ''), "test_mac_receipt_keeps_metadata_and_adds_history_evidence"),
        ("Windows executed history ABI wrong accepted", mutated_windows_driver('if application.narwhal_history_abi() != 1:', 'if False:'),
            "test_windows_build_stage_and_executed_probe_contract"),
        ("Windows executed history JSON unchecked", mutated_windows_driver('getattr(application, "narwhal_history_json")', 'pass'),
            "test_windows_build_stage_and_executed_probe_contract"),
    ]
    for label, mutant, test in mutants:
        with mutant:
            result = unittest.TextTestRunner(stream=io.StringIO()).run(ApplicationPackaging(test))
        if result.wasSuccessful():
            raise AssertionError("mutation survived: " + label)
        restored = unittest.TextTestRunner(stream=io.StringIO()).run(ApplicationPackaging(test))
        if not restored.wasSuccessful():
            raise AssertionError("restored test failed: " + label)
        print("RED -> GREEN:", label)
    print(f"{len(mutants)} packaging mutations killed; no source files changed")


if __name__ == "__main__":
    if sys.argv[1:] == ["--mutation-check"]:
        mutation_checks()
    else:
        unittest.main()
