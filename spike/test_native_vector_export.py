"""Host boundary suite for required Rust PDF/SVG/AI writers (narwhal3d/vector_export.py).

Format invariants, xref offsets, layers, SHA-256 byte-identity, and the 744-row
golden corpus live in Rust (native/pure_core/tests/vector23_golden.rs). This
suite checks Python Stroke, title/iterable marshalling, file/fd/OS I/O semantics,
optional external pdfinfo/gs validation, and native protocol refusal boundaries.
"""
import dataclasses
import hashlib
import importlib.util
import io
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import types
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
pkg = types.ModuleType("narwhal3d")
pkg.__path__ = [str(ROOT / "narwhal3d")]
sys.modules["narwhal3d"] = pkg


def load(name):
    spec = importlib.util.spec_from_file_location("narwhal3d." + name, ROOT / "narwhal3d" / (name + ".py"))
    mod = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = mod
    spec.loader.exec_module(mod)
    setattr(pkg, name, mod)
    return mod


native = load("native_vector_export")
ve = load("vector_export")
BZ = (((0.0, 0.0), (1.0, 2.0), (3.0, 4.0), (5.0, 6.0)),)
S = ve.Stroke(BZ)


class NativeVectorHost(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        native._binding()

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix="vector23-")
        self.addCleanup(self.tmp.cleanup)
        self.directory = Path(self.tmp.name)
        self.path = self.directory / "output"
        self.path.write_bytes(b"KEEP EXISTING DESTINATION")

    def test_module_stroke_smoke_and_ai_alias(self):
        self.assertNotIn("bpy", sys.modules)
        self.assertEqual([f.name for f in dataclasses.fields(ve.Stroke)],
                         ["beziers", "closed", "rgb", "width_mm", "layer"])
        self.assertEqual(ve.Stroke(beziers=()).layer, "")
        with self.assertRaises(dataclasses.FrozenInstanceError):
            S.closed = True
        visits = []
        def once():
            visits.append(True)
            yield S
        before = native._native_calls
        pdf_n = ve.write_pdf(self.path, once(), 210.0, 297.0, "T")
        pdf_bytes = self.path.read_bytes()
        self.assertEqual(visits, [True])
        self.assertEqual(pdf_n, len(pdf_bytes))
        self.assertTrue(pdf_bytes.startswith(b"%PDF-1.4"))
        self.assertEqual(native._native_calls, before + 1)
        ai_n = ve.write_ai(self.path, [S], 210.0, 297.0, "T")
        self.assertEqual((ai_n, self.path.read_bytes()), (pdf_n, pdf_bytes))
        svg_n = ve.write_svg(self.path, [ve.Stroke(BZ, layer='Ω & <"é">')], 210.0, 297.0, unit=("微米", 0.001, 13))
        svg_bytes = self.path.read_bytes()
        self.assertEqual(svg_n, len(svg_bytes))
        self.assertIn("Ω &amp; &lt;&quot;é&quot;&gt;".encode(), svg_bytes)
        self.assertIn("微米".encode(), svg_bytes)
        if shutil.which("pdfinfo"):
            p = self.directory / "check.pdf"
            ve.write_pdf(p, [ve.Stroke(BZ, closed=True, rgb=(1.0, 0.0, 0.0), width_mm=0.5, layer="Top")], 210.0, 297.0, "T")
            info = subprocess.run(["pdfinfo", str(p)], capture_output=True, text=True)
            self.assertEqual(info.returncode, 0, info.stderr)
            self.assertIn("Pages:           1", info.stdout)
            if shutil.which("gs"):
                gs = subprocess.run(["gs", "-q", "-dNOPAUSE", "-dBATCH", "-sDEVICE=nullpage", str(p)], capture_output=True, text=True)
                self.assertEqual(gs.returncode, 0, gs.stderr)
                self.assertEqual(gs.stderr.strip(), "")

    def test_original_nonstring_title_iterable_atoms_are_exact(self):
        raw = (ROOT / "native/pure_core/tests/fixtures/vector23_titles.txt").read_bytes()
        self.assertEqual(hashlib.sha256(raw.replace(b"\r\n", b"\n")).hexdigest(),
                         "b0e3be1f468939ef0d57a7a924f74abe8e296b679b24e3bbda69fdcfe0346f3f")
        for row in raw.decode().splitlines():
            lengths, text, expected = row.split("|")
            data = bytes.fromhex(text)
            pos = 0
            parts = []
            for length in ([] if not lengths else list(map(int, lengths.split(",")))):
                parts.append(data[pos:pos + length].decode("latin-1"))
                pos += length
            want = bytes.fromhex(expected)
            count = ve.write_pdf(self.path, [], 210.0, 297.0, iter(parts))
            self.assertEqual(self.path.read_bytes(), want)
            self.assertEqual(count, len(want))

    def test_latin1_unicode_and_nonstring_title_errors_are_not_coerced(self):
        for title, error, message in (
            (123, TypeError, "'int' object is not iterable"),
            (None, TypeError, "'NoneType' object is not iterable"),
            (b"abc", TypeError, "sequence item 0: expected str instance, int found"),
        ):
            with self.subTest(title=title), self.assertRaises(error) as caught:
                ve.write_pdf(self.path, [], 210.0, 297.0, title)
            self.assertEqual(str(caught.exception), message)
        with self.assertRaises(UnicodeEncodeError):
            ve.write_pdf(self.path, [S], 210.0, 297.0, "Ω")
        with self.assertRaises(UnicodeEncodeError):
            ve.write_pdf(self.path, [ve.Stroke(BZ, layer="Ω")], 210.0, 297.0)
        self.assertEqual(self.path.read_bytes(), b"KEEP EXISTING DESTINATION")

    def test_invalid_inputs_never_open_destination(self):
        cases = [
            ([ve.Stroke((((0.0, 0.0), (1.0, 2.0)),))], 210.0, 297.0, None),
            ([ve.Stroke((((0.0, 0.0), (1.0, 2.0, 3.0), (3.0, 4.0), (5.0, 6.0)),))], 210.0, 297.0, None),
            ([ve.Stroke((((0.0, 0.0), (float("nan"), 2.0), (3.0, 4.0), (5.0, 6.0)),))], 210.0, 297.0, None),
            ([ve.Stroke(BZ, rgb=(float("inf"), 0.0, 0.0))], 210.0, 297.0, None),
            ([ve.Stroke(BZ, width_mm=float("nan"))], 210.0, 297.0, None),
            ([S], float("nan"), 297.0, None), ([S], 210.0, float("inf"), None),
            ([S], 210.0, 297.0, ("mm", 0.0, 4)), ([S], 210.0, 297.0, ("mm", -1.0, 4)),
            ([S], 210.0, 297.0, ("mm", float("nan"), 4)),
            ([S], 210.0, 297.0, ("mm", 1.0, -1)), ([S], 210.0, 297.0, ("mm", 1.0, 4097)),
            ([S], 210.0, 297.0, ("mm", 1e-320, 4)),
        ]
        for strokes, w, h, unit in cases:
            with patch("builtins.open", side_effect=AssertionError("opened invalid destination")):
                with self.assertRaises(native.VectorInputError):
                    ve.write_svg(self.path, strokes, w, h, unit=unit)
            self.assertEqual(self.path.read_bytes(), b"KEEP EXISTING DESTINATION")
        with self.assertRaises(native.VectorInputError):
            ve.write_pdf(self.path, [S], 1e308, 297.0)
        with self.assertRaisesRegex(native.VectorInputError, "integer RGB exceeds"):
            ve.write_svg(self.path, [ve.Stroke(BZ, rgb=(10**100, 0, 0))], 210.0, 297.0)
        self.assertEqual(self.path.read_bytes(), b"KEEP EXISTING DESTINATION")

    def test_missing_stale_library_and_native_protocol_refusals(self):
        with patch.dict(os.environ, {"NARWHAL_PURE_CORE": str(self.directory / "missing.so")}):
            with self.assertRaisesRegex(native.NativeVectorError, "missing or stale"):
                ve.write_pdf(self.path, [S], 210.0, 297.0)
        self.assertEqual(self.path.read_bytes(), b"KEEP EXISTING DESTINATION")
        self.assertGreater(ve.write_pdf(self.path, [S], 210.0, 297.0), 0)
        self.path.write_bytes(b"KEEP EXISTING DESTINATION")
        class OldLibrary:
            @staticmethod
            def narwhal_pure_core_abi_version(): return 1
        with patch.object(native, "_cache", None), patch.object(native.C, "CDLL", return_value=OldLibrary()):
            with self.assertRaisesRegex(native.NativeVectorError, "missing or stale"):
                ve.write_svg(self.path, [S], 210.0, 297.0)
        encode, length, copy, free, validate = native._binding()
        for code, kind in ((0, native.NativeVectorError), (-2, native.VectorInputError), (-3, native.VectorInputError), (-4, native.VectorInputError), (-5, native.VectorInputError), (17, native.NativeVectorError)):
            with patch.object(native, "_binding", return_value=(lambda *a: code, length, copy, free, validate)):
                with self.assertRaises(kind):
                    ve.write_pdf(self.path, [S], 210.0, 297.0)
        def bad_magic(handle, out, capacity, written):
            code = copy(handle, out, capacity, written); out[0] = 0; return code
        for new_len, new_copy in ((lambda h: 0, copy), (lambda h: 512 * 1024 * 1024 + 1, copy), (length, lambda *a: 0), (length, bad_magic)):
            before = native._native_calls
            released = []
            def release(handle):
                released.append(handle.value)
                free(handle)
            with patch.object(native, "_binding", return_value=(encode, new_len, new_copy, release, validate)):
                with self.assertRaises(native.NativeVectorError):
                    ve.write_pdf(self.path, [S], 210.0, 297.0)
            self.assertEqual(len(released), 1)
            self.assertEqual(native._native_calls, before)
            self.assertEqual(self.path.read_bytes(), b"KEEP EXISTING DESTINATION")
        for pdf in (True, False):
            def corrupt(handle, out, capacity, written):
                code = copy(handle, out, capacity, written)
                if pdf:
                    data = bytes(out[:capacity])
                    out[data.index(b"startxref\n") + 10] = ord("x")
                else:
                    out[capacity - 8] = 255
                return code
            with patch.object(native, "_binding", return_value=(encode, length, corrupt, free, validate)):
                with self.assertRaisesRegex(native.NativeVectorError, "framing/xref/UTF-8"):
                    (ve.write_pdf if pdf else ve.write_svg)(self.path, [S], 210.0, 297.0)
            self.assertEqual(self.path.read_bytes(), b"KEEP EXISTING DESTINATION")

    def test_host_io_errors_fd_generator_and_direct_file_loading(self):
        for path in (self.directory, self.directory / "absent" / "out"):
            with self.assertRaises(OSError) as original:
                with open(path, "wb"):
                    pass
            with self.assertRaises(type(original.exception)) as actual:
                ve.write_pdf(path, [S], 210.0, 297.0)
            self.assertEqual(actual.exception.errno, original.exception.errno)
            self.assertEqual(actual.exception.filename, original.exception.filename)
        denied = PermissionError(13, "injected open failure", str(self.path))
        with patch("builtins.open", side_effect=denied) as opened:
            with self.assertRaises(PermissionError) as caught:
                ve.write_pdf(self.path, [S], 210.0, 297.0)
        self.assertIs(caught.exception, denied)
        opened.assert_called_once_with(self.path, "wb")
        class BrokenStream(io.BytesIO):
            def write(self, data):
                raise OSError("write failure")
        stream = BrokenStream()
        with patch("builtins.open", return_value=stream) as opened:
            with self.assertRaises(OSError):
                ve.write_pdf(self.path, [S], 210.0, 297.0)
        self.assertTrue(stream.closed)
        opened.assert_called_once_with(self.path, "wb")
        close_failure = OSError("injected stream close failure")
        class BrokenClose(io.BytesIO):
            def __exit__(self, *args):
                super().__exit__(*args)
                raise close_failure
        stream = BrokenClose()
        with patch("builtins.open", return_value=stream):
            with self.assertRaises(OSError) as caught:
                ve.write_pdf(self.path, [S], 210.0, 297.0)
        self.assertIs(caught.exception, close_failure)
        self.assertTrue(stream.closed)
        self.assertEqual(ve.write_pdf(os.devnull, [S], 210.0, 297.0),
                         len(native.encode([S], 210.0, 297.0, pdf=True)))
        fd = os.open(self.path, os.O_WRONLY)
        try:
            count = ve.write_svg(fd, [S], 210.0, 297.0)
            self.assertEqual(count, self.path.stat().st_size)
            with self.assertRaises(OSError):
                os.fstat(fd)
            fd = None
        finally:
            if fd is not None:
                os.close(fd)
        self.path.write_bytes(b"KEEP EXISTING DESTINATION")
        def broken():
            yield S
            raise RuntimeError("input iterator failed")
        with self.assertRaisesRegex(RuntimeError, "input iterator failed"):
            ve.write_pdf(self.path, broken(), 210.0, 297.0)
        self.assertEqual(self.path.read_bytes(), b"KEEP EXISTING DESTINATION")
        name = "absent_vector_parent.vector_export"
        spec = importlib.util.spec_from_file_location(name, ROOT / "narwhal3d/vector_export.py")
        module = importlib.util.module_from_spec(spec)
        with patch.dict(sys.modules, {name: module, "narwhal3d.native_pure": None, "narwhal3d_native_pure": None}):
            spec.loader.exec_module(module)
            self.assertGreater(module.write_svg(self.path, [module.Stroke(BZ)], 210.0, 297.0), 0)
        self.assertTrue(self.path.read_bytes().endswith(b"</svg>\n"))

    @unittest.skipIf(os.name == "nt", "Unix mode bits, symlink and FIFO setup")
    def test_original_inode_hardlink_symlink_mode_and_readonly_parent_semantics(self):
        self.path.chmod(0o640)
        link = self.directory / "link"; link.symlink_to(self.path)
        hard = self.directory / "hard"; os.link(self.path, hard)
        inode, link_inode = self.path.stat().st_ino, link.lstat().st_ino
        directory_mode = self.directory.stat().st_mode & 0o777
        expected = bytes(native.encode([S], 210.0, 297.0, pdf=True))
        try:
            self.directory.chmod(0o555)
            self.assertEqual(ve.write_pdf(link, [S], 210.0, 297.0), len(expected))
        finally:
            self.directory.chmod(directory_mode)
        self.assertTrue(link.is_symlink())
        self.assertEqual((link.lstat().st_ino, self.path.stat().st_ino, hard.stat().st_ino), (link_inode, inode, inode))
        self.assertEqual(self.path.stat().st_mode & 0o777, 0o640)
        self.assertEqual((self.path.read_bytes(), hard.read_bytes()), (expected, expected))
        fifo = self.directory / "fifo"
        os.mkfifo(fifo)
        reader = os.open(fifo, os.O_RDONLY | os.O_NONBLOCK)
        try:
            self.assertEqual(ve.write_pdf(fifo, [S], 210.0, 297.0), len(expected))
            self.assertEqual(os.read(reader, len(expected) + 1), expected)
        finally:
            os.close(reader)


if __name__ == "__main__":
    unittest.main(verbosity=2)
