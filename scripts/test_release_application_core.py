#!/usr/bin/env python3
"""Host-only metadata/history-core packaging gates; no native build or OS acceptance.

Python tests existing packaging orchestration. Binary parsing uses a synthetic PE,
not a product DLL. Mutants run in memory so other agents never see broken files.
"""
import inspect
import io
import linecache
from pathlib import Path
import re
import sys
import textwrap
import tomllib
import types
import unittest
from unittest.mock import patch

import build_linux_native as linux_build

ROOT = Path(__file__).resolve().parents[1]
SO = "libnarwhal_application_core.so"
DLL = "narwhal_application_core.dll"
LICENSE = "application_core-OPENNURBS.txt"


class ApplicationPackaging(unittest.TestCase):
    def test_mandatory_build_and_package_contracts(self):
        self.assertEqual(linux_build.COMPONENTS["application_core"], (SO,))

    def test_source_inventory_and_locked_licenses(self):
        inputs = linux_build.inventory(ROOT, "application_core")
        for name in ("Cargo.toml", "Cargo.lock", "OPENNURBS_LICENSE", "generate_ordinal.rs", "src/ordinal_map.rs"):
            relative = "native/application_core/" + name
            self.assertEqual(inputs[relative], linux_build.digest(ROOT / relative))
        self.assertFalse(any("/target/" in name for name in inputs))
        self.assertIn("native/command_core/src/engine.rs", inputs)
        self.assertIn("native/pure_core/src/coords_owned.rs", inputs)
        notices = (ROOT / "licenses/Native-Rust-Dependencies.txt").read_text()
        lock = tomllib.loads((ROOT / "native/application_core/Cargo.lock").read_text())
        for crate in lock["package"]:
            if "source" in crate:
                self.assertIn(crate["name"] + " " + crate["version"] + " —", notices)
        table = (ROOT / "native/application_core/src/ordinal_map.rs").read_text()
        self.assertEqual(len(re.findall(r"^    \(0x", table, re.M)), 205)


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
    mutants = [
        ("Linux build omitted", patch.object(linux_build, "COMPONENTS", {k: v for k, v in linux_build.COMPONENTS.items() if k != "application_core"}), "test_mandatory_build_and_package_contracts"),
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
