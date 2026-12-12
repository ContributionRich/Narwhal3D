"""Required-native STL host-adapter ABI, file integration, and refusal smoke.

Run with NARWHAL_PURE_CORE pointing to the current build. No auto-build,
Python codec oracle, missing-library skip, or fallback is permitted.
File-format, outward-normal, degeneracy, and grammar cases live in Rust's
stl_owned, stl_host_cases, stl_name_prefix, and stl_legacy_abi suites.
"""
import ast
import ctypes
import types
import errno
import importlib.util
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import Mock, patch

ROOT = Path(__file__).resolve().parents[1]


def load(name, filename):
    spec = importlib.util.spec_from_file_location(name, ROOT / "narwhal3d" / filename)
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


stl = load("narwhal_stl_writer", "stl_writer.py")
native = stl._native_stl()
TRIANGLE = ((0., 0., 0.), (1., 0., 0.), (0., 1., 0.))


class NativeSTLTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.binding = native._binding()  # Missing/stale is a test FAILURE.
        cls.binary = native.encode_stl([TRIANGLE], binary=True)
        cls.ascii = native.encode_stl([TRIANGLE], binary=False)

    def test_real_abi_and_independent_files(self):
        self.assertNotIn("bpy", sys.modules)
        self.assertTrue(callable(stl.write_stl) and callable(stl.read_stl))
        self.assertIsInstance(self.binding["stl_file_decode"], ctypes._CFuncPtr)

    def test_file_routes_and_single_pass_generator(self):
        with tempfile.TemporaryDirectory() as d:
            p = Path(d) / "tri.stl"
            for binary in (True, False):
                seen = []
                def values():
                    seen.append(True)
                    yield TRIANGLE
                enc, dec = native._native_calls, native._native_decode_calls
                self.assertEqual(stl.write_stl(p, values(), binary), len(p.read_bytes()))
                self.assertEqual(stl.read_stl(p), [TRIANGLE])
                self.assertEqual(seen, [True])
                self.assertEqual(native._native_calls, enc + 1)
                self.assertEqual(native._native_decode_calls, dec + 1)

    def test_legacy_name_rules(self):
        for name, expected in [(None, "None"), (0, "0"),
                               ("\u2003solid unsafe", "Narwhal 3D"),
                               ("é" * 81 + "\u2603", "é" * 80)]:
            with self.subTest(name=name):
                self.assertEqual(native.encode_stl([], name, True)[:80], expected.encode("latin-1").ljust(80, b" "))
        for name in (None, 0, False):
            self.assertEqual(native.encode_stl([], name, False), b"solid Narwhal 3D\nendsolid Narwhal 3D\n")
        with self.assertRaises(UnicodeEncodeError):
            native.encode_stl([], "\u2603", False)

    def test_binary_f32_overflow_and_nonfinite_mesh_error_mapping(self):
        large = ((1e100, 0., 0.), (0., 1., 0.), (0., 0., 0.))
        with self.assertRaisesRegex(OverflowError, "float too large to pack with f format"):
            native.encode_stl([large], binary=True)
        bad_mesh = native.encode_stl([((float("nan"), 0., 0.), (1., 0., 0.), (0., 1., 0.))], binary=True)
        with self.assertRaisesRegex(ValueError, "nonfinite"):
            native.decode_stl_mesh(bad_mesh)

    def test_missing_invalid_and_stale_refuse_without_touching_destination(self):
        with tempfile.TemporaryDirectory() as d:
            p = Path(d) / "existing.stl"
            bad = Path(d) / "bad.so"
            bad.write_bytes(b"not a library")
            for library in (str(Path(d) / "absent.so"), str(bad)):
                with self.subTest(library=library), patch.dict(os.environ, NARWHAL_PURE_CORE=library):
                    p.write_bytes(b"keep me")
                    for binary in (True, False):
                        with self.assertRaises(native.NativeSTLError):
                            stl.write_stl(p, [TRIANGLE], binary)
                        self.assertEqual(p.read_bytes(), b"keep me")
                    with self.assertRaises(native.NativeSTLError):
                        native.decode_stl(self.binary)
            # Real ABI-1 function, but an old library missing owned exports.
            class OldLibrary:
                narwhal_pure_core_abi_version = self.binding["library"].narwhal_pure_core_abi_version
            with patch.object(native, "_cache", None), patch.object(native.C, "CDLL", return_value=OldLibrary()):
                with self.assertRaisesRegex(native.NativeSTLError, "stale"):
                    native.encode_stl([TRIANGLE])
            class WrongABI:
                def narwhal_pure_core_abi_version(self):
                    return 99
            wrong = WrongABI()
            # A plain function allows ctypes signature attributes in the loader.
            wrong.narwhal_pure_core_abi_version = lambda: 99
            with patch.object(native, "_cache", None), patch.object(native.C, "CDLL", return_value=wrong):
                with self.assertRaisesRegex(native.NativeSTLError, "version mismatch"):
                    native.decode_stl(self.binary)

    def test_native_failures_never_replay(self):
        for key, result in [("stl_size_owned", -1), ("stl_size_owned", native._MAX_BYTES + 1),
                            ("stl_encode_owned", -2), ("stl_encode_owned", 0)]:
            # The zero-returning fake writes no bytes: malformed output must refuse.
            binding = dict(self.binding, **{key: lambda *a, result=result: result})
            with self.subTest(key=key, result=result), patch.object(native, "_binding", return_value=binding):
                before = native._native_calls
                with self.assertRaises(native.NativeSTLError):
                    native.encode_stl([TRIANGLE])
                self.assertEqual(native._native_calls, before)
        with tempfile.TemporaryDirectory() as d:
            p = Path(d) / "keep.stl"
            p.write_bytes(b"keep")
            with patch.object(native, "encode_stl", return_value=None):
                with self.assertRaises(native.NativeSTLError):
                    stl.write_stl(p, iter([TRIANGLE]))
            self.assertEqual(p.read_bytes(), b"keep")
        binding = dict(self.binding, stl_file_decode=lambda *a: -2)
        with patch.object(native, "_binding", return_value=binding):
            with self.assertRaises(native.NativeSTLError):
                native.decode_stl(self.binary)

    def test_untrusted_decode_counts_are_bounded_before_decode(self):
        for count in (1, 9 * (native._MAX_TRIANGLES + 1), native._MAX_BYTES):
            binding = dict(self.binding, stl_file_size=lambda *a: count)
            binding["stl_file_decode"] = lambda *a: self.fail("must not allocate/decode")
            with self.subTest(count=count), patch.object(native, "_binding", return_value=binding):
                with self.assertRaises(native.NativeSTLError):
                    native.decode_stl(self.binary)
        with patch.object(native, "_MAX_BYTES", 10):
            with self.assertRaisesRegex(ValueError, "byte limit"):
                native.decode_stl(self.binary)
        with patch.object(native, "_MAX_TRIANGLES", 0):
            with self.assertRaisesRegex(ValueError, "triangle limit"):
                native.encode_stl([TRIANGLE])

    def test_malformed_error_messages(self):
        cases = [
            (b"facet\nfacet", "facet not closed by endfacet"),
            (b"vertex 0 0 0", "vertex outside a facet"),
            (b"facet\nvertex 0 0 0\n" * 1, "facet not closed by endfacet"),
            (b"facet\n" + b"vertex 0 0 0\n" * 4, "facet has more than 3 vertices"),
            (b"facet\nvertex x 0", "vertex has fewer than 3 components"),
            (b"endfacet", "endfacet without an open facet"),
            (b"facet\nendfacet", "facet has 0 vertices, need exactly 3"),
            (b"facet\nvertex 1__0 0 0", "could not convert string to float: '1__0'"),
        ]
        for body, error in cases:
            with self.subTest(body=body), self.assertRaises(ValueError) as caught:
                native.decode_stl(b"solid test\n" + body)
            expected = error if error.startswith("could") else "STL ASCII: " + error
            self.assertEqual(str(caught.exception), expected)
        for data, error in [(b"", "STL binary truncated: 0 bytes, need at least 84 (header + count)"),
                            (self.binary[:-1], "STL binary truncated: 133 bytes but count=1 requires 134")]:
            with self.assertRaises(ValueError) as caught:
                native.decode_stl(data)
            self.assertEqual(str(caught.exception), error)

    def test_file_limits_and_os_errors_preserve_destination(self):
        with tempfile.TemporaryDirectory() as d:
            p = Path(d) / "tri.stl"
            p.write_bytes(self.binary)
            with patch.object(native, "_MAX_BYTES", 10):
                with self.assertRaisesRegex(ValueError, "byte limit"):
                    stl.read_stl(p)
            self.assertEqual(p.read_bytes(), self.binary)
            with self.assertRaises(FileNotFoundError):
                stl.read_stl(Path(d) / "absent")
            directory_error = PermissionError if sys.platform == "win32" else IsADirectoryError
            directory_errno = errno.EACCES if sys.platform == "win32" else errno.EISDIR
            with self.assertRaises(directory_error) as caught:
                stl.write_stl(d, [TRIANGLE])
            self.assertIs(type(caught.exception), directory_error)
            self.assertEqual(caught.exception.errno, directory_errno)
            with self.assertRaises(ValueError):
                stl.write_stl(p, [((0, 0, 0), (1, 0, 0))])
            self.assertEqual(p.read_bytes(), self.binary)
            with patch.object(native, "_MAX_NAME", 2):
                with self.assertRaisesRegex(ValueError, "name limit"):
                    native.encode_stl([], "too long", False)

    def test_file_detector_and_unicode_host_guard(self):
        data = b"solid".ljust(80, b" ") + self.binary[80:]
        self.assertEqual(native.decode_stl(data), [])
        self.assertEqual(stl._read_binary(data), [TRIANGLE])
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "unicode.stl"
            for prefix in ("\u2003", "\u2028", "\u3000"):
                stl.write_stl(path, [TRIANGLE], name=prefix + "SoLiD triangle")
                self.assertEqual(path.read_bytes()[:80], b"Narwhal 3D".ljust(80, b" "))
                self.assertEqual(stl.read_stl(path), [TRIANGLE])

    def test_shared_binding_cache_and_optional_formats_need_no_stl_exports(self):
        shared = load("stl_cleanup_shared_binding_test", "native_pure.py")
        syntax = ast.parse((ROOT / "narwhal3d/native_pure.py").read_text())
        identifiers = {node.id for node in ast.walk(syntax) if isinstance(node, ast.Name)}
        identifiers.update(node.name for node in ast.walk(syntax) if isinstance(node, ast.FunctionDef))
        for obsolete in ("encode_stl", "decode_stl", "decode_stl_mesh", "_name_ptr",
                         "_stl_mesh_decode_binding", "_stl_mesh_native_active", "_stlm_signature",
                         "_stlm_binding", "_native_calls", "_native_decode_calls",
                         "_native_stl_mesh_calls", "_MAX_STL_TRIANGLES", "_STL_MESH_NATIVE_MIN_BYTES"):
            self.assertFalse(hasattr(shared, obsolete), obsolete)
            self.assertNotIn(obsolete, identifiers)
        for missing in ((), ("obj_decode_size", "obj_decode")):
            functions = {"narwhal_pure_core_abi_version": Mock(return_value=1)}
            operations = ("obj_decode_size", "obj_decode")
            for name in operations:
                if name not in missing:
                    functions["narwhal_pure_core_" + name] = Mock()
            library = types.SimpleNamespace(**functions)  # deliberately no STL exports
            shared._reset_for_tests()
            with self.subTest(missing=missing), patch.dict(os.environ, {"NARWHAL_PURE_CORE": __file__}), \
                    patch.object(shared.ctypes, "CDLL", return_value=library) as loader:
                binding = shared._binding()
                self.assertIsNotNone(binding)
                self.assertEqual(len(binding), 3)
                for index, name in enumerate(operations):
                    self.assertIs(binding[index], functions.get("narwhal_pure_core_" + name))
                self.assertIs(shared._binding(), binding)
                loader.assert_called_once()
                self.assertTrue(shared.available())
                self.assertIn("ready:", shared.backend_status())
                shared._reset_for_tests()
                self.assertIsNone(shared._native_binding)
                self.assertIsNone(shared._signature)
                self.assertEqual(shared._status, "not checked")
                self.assertEqual(len(shared._binding()), 3)
                self.assertEqual(loader.call_count, 2)
        shared._reset_for_tests()
        with tempfile.TemporaryDirectory() as directory:
            first, second = Path(directory) / "first.so", Path(directory) / "second.so"
            first.touch()
            second.touch()
            with patch.dict(os.environ, {"NARWHAL_PURE_CORE": str(first)}), \
                    patch.object(shared.ctypes, "CDLL", return_value=library) as loader:
                self.assertEqual(shared._binding()[-1], first)
                with patch.dict(os.environ, {"NARWHAL_PURE_CORE": str(second)}):
                    self.assertEqual(shared._binding()[-1], second)
                    self.assertEqual(loader.call_count, 2)
                self.assertEqual(shared._binding()[-1], first)
                self.assertEqual(loader.call_count, 3)
        shared._reset_for_tests()
        with patch.dict(os.environ, {"NARWHAL_PURE_CORE": __file__}), \
                patch.object(shared.ctypes, "CDLL", side_effect=OSError("loader refused")):
            self.assertIsNone(shared._binding())
            self.assertIn("loader refused", shared.backend_status())
        shared._reset_for_tests()
        with patch.dict(os.environ, {"NARWHAL_PURE_CORE": __file__}), \
                patch.object(shared.ctypes, "CDLL", return_value=types.SimpleNamespace(
                    narwhal_pure_core_abi_version=Mock(return_value=2))):
            self.assertIsNone(shared._binding())
            self.assertIn("ABI mismatch", shared.backend_status())

    def test_result_owns_values_after_buffer_lifetime(self):
        first = native.decode_stl(self.binary)
        for _ in range(10):
            native.decode_stl(self.ascii)
        self.assertEqual(first, [TRIANGLE])
        self.assertEqual(stl._facet_normal(*TRIANGLE), (0., 0., 1.))


if __name__ == "__main__":
    unittest.main()
