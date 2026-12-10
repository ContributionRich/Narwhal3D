"""Minimal Python host-adapter smoke for narwhal3d/unitformat.py and native_unitformat.py.

Pure formatting/rounding/mode-resolution tests live in `native/pure_core/tests/unitformat_golden.rs`.
This suite retains only Python-owned host checks: module loading without bpy, candidate delegation,
AST no-computation guards, decimal context guards, missing-library/fault-injection refusals,
HOST-row exception vocabulary, and value/mode/precision coercion order.
"""
from __future__ import annotations

import ast
import ctypes
import decimal
import importlib.util
import os
import re
import struct
import sys
import types

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ADAPTER_FILE = os.path.join(ROOT, "narwhal3d", "native_unitformat.py")
CANDIDATE = os.path.join(ROOT, "narwhal3d", "unitformat.py")
FIXTURE = os.path.join(ROOT, "native", "pure_core", "tests", "fixtures", "unitformat_golden.txt")
REFERENCE_PATH = os.path.join(ROOT, "spike", "unitformat_reference.py")
MODE_NAMES = {0: "Decimal", 1: "Fractional", 2: "Feet & Inches"}
results = []


def check(name):
    def deco(fn):
        try:
            fn()
            results.append((name, "PASS", ""))
        except Exception as e:  # noqa: BLE001
            results.append((name, "FAIL", repr(e)))
    return deco


def _load(name, path, pkg_name=""):
    spec = importlib.util.spec_from_file_location(name, os.path.abspath(path))
    mod = importlib.util.module_from_spec(spec)
    mod.__package__ = pkg_name
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


def _load_candidate_as_package():
    pkg_name = "uf_act_pkg"
    if pkg_name not in sys.modules:
        pkg = types.ModuleType(pkg_name)
        pkg.__path__ = [os.path.join(ROOT, "narwhal3d")]
        pkg.__package__ = pkg_name
        sys.modules[pkg_name] = pkg
    return _load(f"{pkg_name}.candidate", CANDIDATE, pkg_name)


NAT = _load("uf_nat", ADAPTER_FILE)
sys.modules["narwhal3d_native_unitformat"] = NAT
CAND = _load("uf_cand", CANDIDATE)
CAND_PKG = _load_candidate_as_package()
NAT.format_length(1.0, "mm", "Decimal", 2)


@check("module loads without bpy and candidate delegates to qualified adapter")
def _():
    assert "bpy" not in sys.modules
    assert callable(NAT.format_length) and callable(CAND.format_length) and callable(CAND_PKG.format_length)
    assert CAND.native_unitformat is NAT and CAND.format_length is NAT.format_length
    assert os.path.abspath(NAT.__file__) == os.path.abspath(ADAPTER_FILE)
    pkg_adapter = getattr(CAND_PKG, "native_unitformat", None)
    assert pkg_adapter is not None and CAND_PKG.format_length is pkg_adapter.format_length
    assert os.path.abspath(pkg_adapter.__file__) == os.path.abspath(ADAPTER_FILE)
    assert CAND.format_length(1.75, "mm", "Fractional", 16) == CAND.format_length(1.75, "in", "Fractional", 16) == "1-3/4"


@check("AST guards: thin candidate and computation-free native adapter")
def _():
    ctree = ast.parse(open(CANDIDATE, encoding="utf-8").read())
    assert "format_length" not in [n.name for n in ctree.body if isinstance(n, ast.FunctionDef)]
    asrc = open(ADAPTER_FILE, encoding="utf-8").read()
    atree = ast.parse(asrc)
    names = {n.id for n in ast.walk(atree) if isinstance(n, ast.Name)}
    attrs = {n.attr for n in ast.walk(atree) if isinstance(n, ast.Attribute)}
    assert "quantize" not in names and "quantize" not in attrs
    assert "ROUND_HALF_UP" not in names and "gcd" not in names
    assert "RuntimeError" in asrc and "InvalidOperation" in asrc


@check("decimal context guards refuse non-default rounding, exponents, clamp, traps")
def _():
    with decimal.localcontext() as c:
        c.prec = 2
        c.rounding = decimal.ROUND_HALF_UP
        try:
            NAT.format_length(0.0936, "mm", "Fractional", 16)
            raise AssertionError("expected RuntimeError for non-default rounding")
        except RuntimeError:
            pass
    with decimal.localcontext() as c:
        c.prec = 2
        c.rounding = decimal.ROUND_HALF_EVEN
        assert NAT.format_length(0.0936, "mm", "Fractional", 16) is not None
    for field, value in (("Emax", 4), ("Emin", -4), ("clamp", 1)):
        with decimal.localcontext() as c:
            setattr(c, field, value)
            try:
                NAT.format_length(1.25, "mm", "Decimal", 2)
                raise AssertionError(f"expected RuntimeError for {field}")
            except RuntimeError as e:
                assert "custom decimal" in str(e)
    with decimal.localcontext() as c:
        c.traps[decimal.InvalidOperation] = False
        try:
            NAT.format_length(float("inf"), "mm", "Decimal", 2)
            raise AssertionError("expected RuntimeError for disabled trap")
        except RuntimeError as e:
            assert "custom decimal" in str(e)


@check("whitespace-padded mode within 1 MiB resolves; >1 MiB refused")
def _():
    assert NAT.format_length(1.25, "mm", "\u2007" + " " * 1500 + "decimal\u2007", 2) == "1.25"
    try:
        NAT.format_length(1.25, "mm", " " * (1024 * 1024 + 1) + "decimal", 2)
        raise AssertionError("expected ValueError for over-bound mode")
    except ValueError as e:
        assert "unsupported display mode" in str(e)


@check("no-fallback: missing library and fault-injected native replies raise RuntimeError")
def _():
    saved_env = os.environ.get("NARWHAL_PURE_CORE")
    try:
        os.environ["NARWHAL_PURE_CORE"] = "/nonexistent/definitely_missing.so"
        try:
            NAT.format_length(1.0, "mm", "Decimal", 2)
            raise AssertionError("expected RuntimeError for missing library")
        except RuntimeError:
            pass
    finally:
        if saved_env is None:
            os.environ.pop("NARWHAL_PURE_CORE", None)
        else:
            os.environ["NARWHAL_PURE_CORE"] = saved_env

    def _fake_fmt(code, needed_val):
        def fake(value, mode, prec, ctxprec, out, cap, needed_ref):
            ctypes.cast(needed_ref, ctypes.POINTER(ctypes.c_size_t))[0] = needed_val
            return code
        return fake

    saved_req = NAT._require_native
    try:
        for fake_resolve, fake_fmt in (
            (lambda b, n: 99, _fake_fmt(0, 0)),
            (lambda b, n: NAT.UF_DECIMAL, _fake_fmt(NAT.UF_SHORT_BUFFER, 10**9)),
            (lambda b, n: NAT.UF_DECIMAL, _fake_fmt(NAT.UF_OK, 500)),
            (lambda b, n: NAT.UF_DECIMAL, _fake_fmt(99, 0)),
        ):
            NAT._require_native = lambda r=fake_resolve, f=fake_fmt: (r, f)
            try:
                NAT.format_length(1.0, "mm", "Decimal", 2)
                raise AssertionError("expected RuntimeError for injected fault")
            except RuntimeError:
                pass
    finally:
        NAT._require_native = saved_req


def _host_value(s):
    s = s.strip()
    if s in ("inf", "-inf", "nan"):
        return float(s)
    return ast.literal_eval(s)


_HOST_MESSAGE_CLASSES = frozenset({
    "unsupported display mode '' -- use 'Decimal', 'Fractional' or 'Feet & Inches'",
    "unsupported display mode 'Imperial' -- use 'Decimal', 'Fractional' or 'Feet & Inches'",
    "unsupported display mode 'feet_inch' -- use 'Decimal', 'Fractional' or 'Feet & Inches'",
    "unsupported display mode 'x' -- use 'Decimal', 'Fractional' or 'Feet & Inches'",
    "unsupported display mode 'bogus' -- use 'Decimal', 'Fractional' or 'Feet & Inches'",
    "Fraction denominator must be an integer, got 'x'",
    "Fraction denominator must be an integer, got None",
    "Decimal precision must be an integer, got 'x'",
    "Decimal precision must be an integer, got None",
})


@check("live host smoke (1 OK/mode, 1 ERR/code) and all HOST rows match fixture")
def _():
    lines = open(FIXTURE, encoding="utf-8").read().splitlines()
    declared = next(int(m.group(1)) for l in lines if (m := re.search(r"HOST:(\d+)", l)))
    rows = [l.split("\t") for l in lines if l and not l.startswith("#")]

    seen_modes = set()
    for cls, bits, mode_code, prec, ctx, payload, _ in (r for r in rows if r[0] == "OK"):
        mc = int(mode_code)
        if mc in seen_modes:
            continue
        seen_modes.add(mc)
        val = struct.unpack("<d", bytes.fromhex(bits))[0]
        with decimal.localcontext() as c:
            c.prec = int(ctx)
            assert NAT.format_length(val, "mm", MODE_NAMES[mc], int(prec)) == payload
        if len(seen_modes) == 3:
            break
    assert seen_modes == {0, 1, 2}

    seen_errs = set()
    for cls, bits, mode_code, prec, ctx, code_s, _ in (r for r in rows if r[0] == "ERR"):
        code = int(code_s)
        if code in seen_errs:
            continue
        seen_errs.add(code)
        mc, p = int(mode_code), int(prec)
        exp_t, exp_m = (
            (ValueError, f"Decimal precision out of range (0..12): {p}" if mc == 0
             else f"Fraction denominator out of range (1..1024): {p}") if code == 10
            else (ValueError, "cannot convert NaN to integer") if code == 11
            else (decimal.InvalidOperation, "[<class 'decimal.InvalidOperation'>]")
        )
        val = struct.unpack("<d", bytes.fromhex(bits))[0]
        with decimal.localcontext() as c:
            c.prec = int(ctx)
            try:
                NAT.format_length(val, "mm", MODE_NAMES[mc], p)
                raise AssertionError(f"expected {exp_t.__name__}")
            except Exception as e:  # noqa: BLE001
                assert type(e) is exp_t and str(e) == exp_m, (e, exp_t, exp_m)
        if seen_errs == {10, 11, 12}:
            break
    assert seen_errs == {10, 11, 12}

    host_rows = [r for r in rows if r[0] == "HOST"]
    assert len(host_rows) == declared
    assert {r[5] for r in host_rows} == _HOST_MESSAGE_CLASSES
    for _, v_repr, m_repr, p_repr, ctx, msg, _ in host_rows:
        with decimal.localcontext() as c:
            c.prec = int(ctx)
            try:
                NAT.format_length(_host_value(v_repr), "mm", ast.literal_eval(m_repr), ast.literal_eval(p_repr))
                raise AssertionError(f"expected ValueError for HOST row {msg!r}")
            except Exception as e:  # noqa: BLE001
                assert type(e) is ValueError and str(e) == msg, (e, msg)


@check("value/mode/precision coercion order and retired reference absent")
def _():
    for bad, want in (
        ("1.25", "value must be a number, not a string '1.25'"),
        ([1, 2], "value must be a number, got [1, 2]"),
        (None, "value must be a number, got None"),
    ):
        try:
            NAT.format_length(bad, "mm", "bogus", 5)
            raise AssertionError(f"expected ValueError for {bad!r}")
        except ValueError as e:
            assert str(e) == want, (e, want)
    for bad_mode in ("metric", None, 5):
        try:
            NAT.format_length(1.0, "mm", bad_mode, 2)
            raise AssertionError(f"expected ValueError for mode {bad_mode!r}")
        except ValueError:
            pass
    assert NAT.format_length(True, "mm", "Decimal", 0) == "1"
    assert NAT.format_length(False, "mm", "Decimal", 0) == "0"
    assert not os.path.exists(REFERENCE_PATH)


failed = sum(s == "FAIL" for _, s, _ in results)
for name, status, detail in results:
    print(f"[{status}] {name}" + (f"  -- {detail}" if detail else ""))
print(f"\n{len(results) - failed}/{len(results)} passed")
sys.exit(1 if failed else 0)
