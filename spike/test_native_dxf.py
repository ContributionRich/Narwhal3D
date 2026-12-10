"""Required DXF writer/reader host-adapter smoke.

Format, entity, true-color, LWPOLYLINE, SPLINE, and refusal cases live in
Rust (`dxf_owned`, `dxf_reader24`, `dxf_legacy_abi`, `dxf_host_cases`).
This suite keeps the Python host-boundary checks: bpy-free module loading,
ctypes binding types, file I/O routing, call counters, missing/malformed
native refusals, and the optional external `inkscape` reader check.
"""
import ctypes
import importlib.util
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
FIXTURES = ROOT / "native/pure_core/tests/fixtures/dxf_writer23"


def _load(name, filename):
    spec = importlib.util.spec_from_file_location(name, ROOT / "narwhal3d" / filename)
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


dxf = _load("narwhal_dxf_writer", "dxf_writer.py")
rdr = _load("narwhal_dxf_reader", "dxf_reader.py")
writer_native = dxf._native_dxf()
native = rdr._native_dxf()
results = []
TMP = tempfile.mkdtemp(prefix="native_dxf_")


def check(name):
    def decorator(fn):
        try:
            fn()
            results.append((name, "PASS", ""))
        except Exception as exc:
            results.append((name, "FAIL", repr(exc)))
    return decorator


def _captured_writer_bytes():
    return (FIXTURES / "decoder-mixed.dxf").read_bytes()


@check("modules load without bpy and expose required public API and C bindings")
def _():
    assert "bpy" not in sys.modules
    assert callable(dxf.write_dxf) and callable(rdr.read_dxf)
    assert issubclass(rdr.FileFormatError, ValueError)
    binding = writer_native._binding()
    assert all(isinstance(binding[name], ctypes._CFuncPtr)
               for name in ("capacity", "encode", "colors", "units", "abi_version"))


@check("file API routes through required Rust including explicit units and Latin1")
def _():
    entity = {"type": "CIRCLE", "center": (1, 2, 3), "radius": 4, "layer": "café", "true_color": 0}
    for unit in (None, "Inches", "Millimeters", "Unknown"):
        before = writer_native._native_dxf_calls
        path = os.path.join(TMP, "required.dxf")
        n = dxf.write_dxf(path, [entity], {"café": 0x1000000}, unit)
        assert writer_native._native_dxf_calls == before + 1
        data = Path(path).read_bytes()
        assert len(data) == n and b"caf\xe9" in data and b"0\nCIRCLE\n" in data
        assert b"POLYLINE" not in data


@check("read_dxf routes through native decoder and counts success without counting refusals")
def _():
    p = Path(TMP) / "rt.dxf"
    p.write_bytes(_captured_writer_bytes())
    native._cache = None
    before = native._native_decode_dxf_calls
    got = rdr.read_dxf(p)
    assert native._native_decode_dxf_calls == before + 1
    assert got["insunits"] == 4
    assert [e["type"] for e in got["entities"]] == ["LINE", "CIRCLE", "ARC", "POLYLINE"]

    for fname, raw, substr in (("bin.dxf", b"AutoCAD Binary DXF\r\n\x1a\0", "binary"),
                               ("trunc.dxf", b"0\nSECTION\n2\nHEADER\n9\n$ACADVER\n1\n", "truncated")):
        bp = Path(TMP) / fname
        bp.write_bytes(raw)
        before = native._native_decode_dxf_calls
        try:
            rdr.read_dxf(bp)
            raise AssertionError("expected FileFormatError for " + fname)
        except rdr.FileFormatError as exc:
            assert substr in str(exc).lower(), str(exc)
        assert native._native_decode_dxf_calls == before


@check("required decoder missing library and malformed output refuse without counting")
def _():
    old = os.environ.get("NARWHAL_PURE_CORE")
    before = native._native_decode_dxf_calls
    try:
        os.environ["NARWHAL_PURE_CORE"] = os.path.join(TMP, "missing-library")
        native._cache = None
        try:
            native.decode_dxf(_captured_writer_bytes())
            raise AssertionError("missing required decoder was accepted")
        except native.NativeDXFReaderError as exc:
            assert "missing or stale" in str(exc)
        assert native._native_decode_dxf_calls == before
    finally:
        if old is None:
            os.environ.pop("NARWHAL_PURE_CORE", None)
        else:
            os.environ["NARWHAL_PURE_CORE"] = old
        native._cache = None

    real = native._binding
    before = native._native_decode_dxf_calls

    def decode(_data, _length, _limit, out, _capacity, written, _diag):
        ctypes.memmove(out, b"badmagic", 8)
        ctypes.cast(written, ctypes.POINTER(ctypes.c_size_t))[0] = 8
        return 0

    native._binding = lambda: (None, decode)
    try:
        try:
            native.decode_dxf(_captured_writer_bytes())
            raise AssertionError("malformed output was accepted")
        except native.NativeDXFReaderError as exc:
            assert "magic" in str(exc)
        assert native._native_decode_dxf_calls == before
    finally:
        native._binding = real


_GLIB_LOG = re.compile(r"^(\*\* )?\(inkscape:\d+\): ([\w-]+-)?(WARNING|CRITICAL|Message) \*\*:")


def _import_stderr(stderr):
    return "\n".join(line for line in stderr.splitlines()
                     if line.strip() and not _GLIB_LOG.match(line.strip())).strip()


@check("optional external inkscape reader accepts written DXF (and stderr filter works)")
def _():
    noise = ("\n(inkscape:9): Gtk-WARNING **: 15:26:16.946: Theme parsing error: gtk.css:3:1\n"
             "\n** (inkscape:9): WARNING **: 15:25:04.575: Failed to wrap object of type "
             "'PangoFT2FontMap'.\n")
    assert _import_stderr(noise) == ""
    real = "dxf_input.py: unknown entity type 3DFACE"
    assert _import_stderr(noise + real + "\n") == real
    if not shutil.which("inkscape"):
        print("  SKIP: inkscape not found on PATH")
        return
    ents = [
        {"type": "LINE", "p0": (0, 0, 0), "p1": (10, 10, 0), "layer": "0", "color": 7},
        {"type": "CIRCLE", "center": (30, 20, 0), "radius": 5, "layer": "walls", "color": 1},
        {"type": "ARC", "center": (50, 20, 0), "radius": 5, "start_deg": 0, "end_deg": 90, "layer": "0", "color": 5},
        {"type": "POLYLINE", "points": [(0, 50, 0), (20, 50, 0), (20, 70, 0)], "closed": True, "layer": "0", "color": 7},
    ]
    p = os.path.join(TMP, "read.dxf")
    dxf.write_dxf(p, ents, layers={"walls": 1})
    svg = os.path.join(TMP, "read.svg")
    out = subprocess.run(
        ["inkscape", "--export-type=svg", "--export-filename=" + svg, p],
        capture_output=True, text=True, timeout=60)
    assert out.returncode == 0, (out.returncode, out.stderr)
    assert _import_stderr(out.stderr) == "", out.stderr
    s = re.sub(r"\s+", " ", Path(svg).read_text())
    assert len(re.findall(r"<path[\s/>]", s)) >= len(ents)


failed = 0
for name, status, detail in results:
    print(f"[{status}] {name}" + (f" -- {detail}" if detail else ""))
    failed += status == "FAIL"
shutil.rmtree(TMP, ignore_errors=True)
print(f"\n{len(results) - failed}/{len(results)} passed")
sys.exit(1 if failed else 0)
