#!/usr/bin/env python3
"""Which SDK/OCP files the host names for the native runtime identity; no Blender UI.

Hashing, cache guards, the loader inventory and stale images are Rust contracts
(native/application_core/src/{runtime_images,admission}.rs).
"""
import contextlib
import json
import mmap
import os
from pathlib import Path
import sys
import tempfile
import types
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
# Avoid the application's UI __init__; these orchestration modules need no Blender.
package = types.ModuleType("narwhal3d")
package.__path__ = [str(ROOT / "narwhal3d")]
sys.modules["narwhal3d"] = package
from narwhal3d import document_admission as admission, native_geometry as geometry
from narwhal3d.kernel import occt_backend as backend


class Function:
    def __init__(self, result=0):
        self.result = result

    def __call__(self, *args):
        return self.result


def library(path):
    result = types.SimpleNamespace()
    for name in ("abi_version", "capabilities", "edit_session_import",
                 "edit_session_move_mode", "edit_session_release"):
        value = (geometry.ABI_VERSION if name == "abi_version" else
                 geometry.CAP_EDIT_SESSIONS if name == "capabilities" else 0)
        if Path(path).read_bytes() == b"invalid" and name == "abi_version":
            value = 0
        setattr(result, "narwhal_geometry_core_" + name, Function(value))
    return result


class RuntimeTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name).resolve()
        self.source = self.root / "narwhal3d" / "native_geometry.py"
        self.source.parent.mkdir()
        self.source.write_bytes(b"resolver source")
        self.decoder = self.root / "_rhino3dm.so"
        self.ocp = self.root / "OCP.so"
        self.kernel = self.root / "libTKBRep.so"
        self.unrelated = self.root / "unrelated.so"
        for path in (self.decoder, self.ocp, self.kernel, self.unrelated):
            path.write_bytes(b"binary-original")
        self.modules = {
            "rhino3dm": types.SimpleNamespace(__version__="same-version"),
            "rhino3dm._rhino3dm": types.SimpleNamespace(__file__=str(self.decoder)),
            "OCP": types.SimpleNamespace(__version__="same-version"),
            "OCP.OCP": types.SimpleNamespace(__file__=str(self.ocp)),
        }
        self.modules["OCP"].OCP = self.modules["OCP.OCP"]
        self.stack = contextlib.ExitStack()
        self.addCleanup(self.stack.close)
        self.stack.enter_context(patch.dict(sys.modules, self.modules))
        # K1: the exact kernel binding is the native geometry library recipe replay
        # selected (occt_backend.document_kernel_binding), not an OCP extension.
        self.stack.enter_context(patch.object(
            backend, "document_kernel_binding", lambda: ("same-version", str(self.ocp))))
        self.stack.enter_context(patch.dict(os.environ))
        os.environ.pop("NARWHAL_GEOMETRY_CORE", None)
        self.stack.enter_context(patch.object(geometry, "__file__", str(self.source)))
        self.stack.enter_context(patch.object(geometry, "_cdll_factory", side_effect=library))
        # Really mapped, so the native loader inventory of this process lists them.
        for path in (self.kernel, self.unrelated):
            with path.open("rb") as stream:
                self.stack.enter_context(contextlib.closing(
                    mmap.mmap(stream.fileno(), 0, access=mmap.ACCESS_READ)))
        self.stack.enter_context(patch.object(geometry, "_signature", None))
        self.stack.enter_context(patch.object(geometry, "_binding_cache", None))
        self.core = geometry._candidates()[0]
        self.core.parent.mkdir(parents=True)
        self.core.write_bytes(b"core-original")

    def identity(self):
        return json.loads(admission.runtime_identity())

    def rewrite(self, path):
        stamp = path.stat()
        path.write_bytes(b"X" * stamp.st_size)
        os.utime(path, ns=(stamp.st_atime_ns, stamp.st_mtime_ns))

    def test_decoder_same_version_changes(self):
        before = self.identity()
        self.rewrite(self.decoder)
        self.assertNotEqual(before, self.identity())

    def test_ocp_extension_changes(self):
        self.assertEqual(backend.document_kernel_binding(), ("same-version", str(self.ocp)))
        before = self.identity()
        self.rewrite(self.ocp)
        self.assertNotEqual(before, self.identity())

    @unittest.skipUnless(sys.platform == "linux", "maps the fixture as a Linux mapping")
    def test_linked_kernel_changes(self):
        before = self.identity()
        self.rewrite(self.kernel)
        self.assertNotEqual(before, self.identity())

    def test_default_binary_changes(self):
        before = self.identity()
        self.rewrite(self.core)
        self.assertNotEqual(before, self.identity())

    def test_identity_helper_source_changes(self):
        helper = self.root / "document_admission.py"
        helper.write_bytes(b"helper-source")
        with patch.object(admission, "__file__", str(helper)):
            before = self.identity()
            self.rewrite(helper)
            self.assertNotEqual(before, self.identity())

    def test_resolver_source_changes(self):
        before = self.identity()
        self.rewrite(self.source)
        self.assertNotEqual(before, self.identity())

    def test_override_and_actual_selection(self):
        before = self.identity()
        override = self.root / "override.so"
        override.write_bytes(b"override")
        os.environ["NARWHAL_GEOMETRY_CORE"] = str(override)
        after = self.identity()
        self.assertNotEqual(before, after)
        self.assertEqual(geometry._binding_cache.path, override)
        self.assertEqual(after[-2][0], str(override.resolve()))
        self.rewrite(override)
        self.assertNotEqual(after, self.identity())

    def test_bad_first_candidate_uses_actual_abi_qualified_binding(self):
        self.core.write_bytes(b"invalid")
        second = geometry._candidates()[1]
        second.parent.mkdir(parents=True)
        second.write_bytes(b"core-second")
        result = self.identity()
        self.assertEqual(geometry._binding_cache.path, second)
        self.assertEqual(result[-2][0], str(second.resolve()))

    def test_new_default_after_cached_unavailability(self):
        self.core.unlink()
        before = self.identity()
        self.core.write_bytes(b"core-installed")
        self.assertNotEqual(before, self.identity())

    def test_irrelevant_environment_and_library_do_not_change_identity(self):
        before = self.identity()
        os.environ["NARWHAL_UNRELATED"] = "untrusted-claim"
        os.environ[admission.ENVIRONMENT] = "/not-a-runtime-identity"
        os.environ["NARWHAL_RUNTIME_IDENTITY"] = "forged"
        self.rewrite(self.unrelated)
        self.assertEqual(before, self.identity())

    def test_missing_required_binary_fails_closed(self):
        self.decoder.unlink()
        with self.assertRaises(OSError):
            self.identity()

    def test_native_hash_capability_required_without_python_fallback(self):
        from narwhal3d import native_document_session as session
        with self.decoder.open("rb") as stream:
            with patch.object(session, "load_library", return_value=types.SimpleNamespace()):
                with self.assertRaisesRegex(session.SessionUnavailable, "SHA256 exports unavailable"):
                    session.runtime_file_sha256(stream, self.decoder.stat().st_size)
                with self.assertRaisesRegex(session.SessionUnavailable, "admission exports unavailable"):
                    admission.worker_runtime_images()

    def test_contract_includes_runtime(self):
        native = types.SimpleNamespace(executable=lambda feature: None)
        with patch.object(package, "native_document", native, create=True):
            before = admission.contract()
            self.rewrite(self.decoder)
            self.assertNotEqual(before, admission.contract())


if __name__ == "__main__":
    unittest.main()
