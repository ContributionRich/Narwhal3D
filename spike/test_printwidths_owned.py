"""Minimal Python host-adapter smoke for narwhal3d/printwidths.py & native_metadata.py.

Pure parsing, warning-formatting, and C ABI checks live in
`native/pure_core/tests/printwidths_host_cases.rs`.
"""
import ctypes
import importlib.util
import os
import struct
import subprocess
import sys
import tempfile
from unittest.mock import patch

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def _load(name, filename):
    spec = importlib.util.spec_from_file_location(name, os.path.join(ROOT, "narwhal3d", filename))
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


pw = _load("owned_printwidths", "printwidths.py")
nm = pw._native_metadata()
read_widths = pw.read_widths
results = []


def check(name):
    def deco(fn):
        try:
            fn()
            results.append((name, "PASS", ""))
        except Exception as e:  # noqa: BLE001
            results.append((name, "FAIL", repr(e)))
    return deco


def _write(content):
    p = os.path.join(tempfile.mkdtemp(), "printwidths.txt")
    with open(p, "w", encoding="utf-8") as fh:
        fh.write(content)
    return p


@check("module loads without bpy and exposes read_widths")
def _():
    assert "bpy" not in sys.modules and callable(read_widths)


@check("1-byte and large (~500 KB) files route through native export")
def _():
    before = nm.status()["calls"]["widths"]
    assert read_widths(_write("7")) == ([7.0], [])
    assert nm.status()["routes"]["widths"] == "native"
    assert nm.status()["calls"]["widths"] == before + 1

    assert read_widths(_write("0.13\n0.18\n" * 25000)) == ([0.13, 0.18], [])
    assert nm.status()["calls"]["widths"] == before + 2


@check("unavailable native library refuses in subprocess (no fallback)")
def _():
    code = (
        "import importlib.util, os, sys, tempfile\n"
        f"sys.path.insert(0, {ROOT!r})\n"
        f"spec = importlib.util.spec_from_file_location('pw_missing', os.path.join({ROOT!r}, 'narwhal3d', 'printwidths.py'))\n"
        "m = importlib.util.module_from_spec(spec); sys.modules['pw_missing'] = m; spec.loader.exec_module(m)\n"
        "p = os.path.join(tempfile.mkdtemp(), 'w.txt'); open(p, 'w').write('0.13\\n')\n"
        "try:\n    m.read_widths(p)\nexcept RuntimeError as e:\n    print('OK', e)\nelse:\n    sys.exit(3)\n"
    )
    env = dict(os.environ, NARWHAL_PURE_CORE="/nonexistent/libnarwhal_pure_core.so")
    out = subprocess.run([sys.executable, "-c", code], capture_output=True, text=True, env=env)
    assert out.returncode == 0 and "OK" in out.stdout and "native export unavailable" in out.stdout


@check("missing export, rejected report, malformed payloads, surrogates, >1 MiB bound")
def _():
    with patch.object(nm, "_load", return_value=(None, None, None)):
        try:
            read_widths(_write("0.13\n"))
            raise AssertionError("expected RuntimeError for missing export")
        except RuntimeError as e:
            assert "native export unavailable" in str(e)

    real = nm._load
    library, rgb, widths = real(os.environ.get("NARWHAL_PURE_CORE") or nm._PACKAGED_LIBRARY)
    assert widths is not None
    with patch.object(nm, "_load", return_value=(library, rgb, lambda *a: 1)):
        try:
            read_widths(_write("0.13\n"))
            raise AssertionError("expected RuntimeError for rejected native report")
        except RuntimeError as e:
            assert "rejected native report" in str(e)

    for payload in (
        struct.pack("<I", 0xFFFFFFFF) + b"\x00" * 4,
        struct.pack("<IdI", 1, float("nan"), 0),
        struct.pack("<IddI", 2, 2.0, 1.0, 0),
        struct.pack("<III", 0, 1, 1) + b"\xff",
    ):
        def broken(data, length, output, capacity, needed, p=payload):
            ctypes.memmove(output, p, len(p))
            ctypes.cast(needed, ctypes.POINTER(ctypes.c_size_t))[0] = len(p)
            return 0
        with patch.object(nm, "_bindings", return_value=(None, None, broken)):
            assert nm.widths_from_text("abc") is None

    assert nm.widths_from_text("\ud800") is None

    try:
        read_widths(_write("0.13\n" * 250000))
        raise AssertionError("expected RuntimeError above 1 MiB bound")
    except RuntimeError as e:
        assert "native size bound" in str(e)


@check("host file I/O: round-trip, universal newlines, empty, missing, invalid UTF-8")
def _():
    assert read_widths(_write("// widths\n0.25\n0.13\n")) == ([0.13, 0.25], [])
    assert read_widths(_write("")) == ([], [])

    p_nl = os.path.join(tempfile.mkdtemp(), "nl.txt")
    with open(p_nl, "wb") as fh:
        fh.write(b";comment\r\n2\r1\r\n0\r\nbad")
    assert read_widths(p_nl) == ([1.0, 2.0], [
        "line 4: 0.0 is not a finite number larger than 0",
        "line 5: 'bad' is not a number",
    ])

    try:
        read_widths(os.path.join(tempfile.gettempdir(), "no_such_printwidths_9999.txt"))
        raise AssertionError("expected FileNotFoundError")
    except FileNotFoundError:
        pass

    p_bad = os.path.join(tempfile.mkdtemp(), "bad.txt")
    with open(p_bad, "wb") as fh:
        fh.write(b"0.13\n\xff\xfe\n")
    try:
        read_widths(p_bad)
        raise AssertionError("expected UnicodeDecodeError")
    except UnicodeDecodeError:
        pass


failed = sum(s == "FAIL" for _, s, _ in results)
for name, status, detail in results:
    print(f"[{status}] {name}" + (f"  -- {detail}" if detail else ""))
print(f"\n{len(results) - failed}/{len(results)} passed")
sys.exit(1 if failed else 0)
