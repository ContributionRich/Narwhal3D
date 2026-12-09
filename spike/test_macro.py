"""Host-adapter smoke for the native command-macro tokenizer. Pure Python, no bpy.

Computational, Unicode, seeded, and documented example coverage lives in
``native/pure_core/tests/macro_golden.rs``. This suite keeps only Python-host
checks: public API surface, retired-route absence, shared adapter & package
import routing, real-library call-count routing, tuple prefix conversion,
non-string MacroError formatting, and missing/stale/malformed-reply refusals.
"""
import ctypes
import importlib.util
import os
import shutil
import sys
import tempfile

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
LIB_NAME = ("narwhal_pure_core.dll" if sys.platform == "win32" else
            "libnarwhal_pure_core.dylib" if sys.platform == "darwin" else
            "libnarwhal_pure_core.so")


def _locate_lib():
    for cand in (
        os.environ.get("NARWHAL_PURE_CORE", ""),
        os.path.join(ROOT, "narwhal3d", "native", LIB_NAME),
        os.path.join(ROOT, "native", "pure_core", "target", "x86_64-unknown-linux-gnu", "release", LIB_NAME),
        os.path.join(ROOT, "native", "pure_core", "target", "release", LIB_NAME),
    ):
        if cand and os.path.isfile(cand):
            return cand
    return None


_LIB = _locate_lib()
if _LIB is None:
    raise SystemExit("pure_core library is not staged or built")
os.environ["NARWHAL_PURE_CORE"] = _LIB


def _load(name, filename):
    spec = importlib.util.spec_from_file_location(name, os.path.join(ROOT, "narwhal3d", filename))
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


NAT = _load("narwhal3d_native_pure", "native_pure.py")
macro = _load("narwhal_test_macro", "macro.py")
tokenize = macro.tokenize
MacroError = macro.MacroError
results = []


def check(name):
    def deco(fn):
        try:
            fn()
            results.append((name, "PASS", ""))
        except Exception as exc:  # noqa: BLE001
            results.append((name, "FAIL", repr(exc)))
    return deco


def _reset():
    NAT._reset_for_tests()


@check("public surface loads without bpy and retired Python/packed routes are gone")
def _():
    assert "bpy" not in sys.modules
    assert callable(tokenize) and issubclass(MacroError, ValueError)
    assert macro.SPECIAL_COMMANDS == frozenset({
        "pause", "multipause", "enter", "enterend",
        "noecho", "echo", "setredrawoff", "setredrawon", "run",
    })
    for gone in ("_split_tokens", "_classify", "_strip_flags", "_command_step",
                 "_clean_value", "_is_fully_quoted", "_find_eq_outside_quotes",
                 "_with_cancel", "_FLAG_CHARS", "NATIVE_MACRO_MIN_BYTES",
                 "NATIVE_MACRO_JSON_MAX_BYTES", "NATIVE_MACRO_PACKED_MIN_BYTES",
                 "_steps_from_packed"):
        assert not hasattr(macro, gone), gone
    for gone in ("_macro_packed_binding", "_valid_macro_packed",
                 "_native_macro_packed", "_macro_packed_native_active"):
        assert not hasattr(NAT, gone), gone
    assert callable(macro._steps_from_json)
    assert macro._native_macro() is NAT and macro.native_pure is NAT
    binding = NAT._macro_binding()
    assert binding is not None and len(binding) == 2 and all(callable(f) for f in binding)


@check("package-relative route (from . import native_pure) shares the native adapter")
def _():
    pkgroot = tempfile.mkdtemp(prefix="macro_pkg_")
    try:
        pkgdir = os.path.join(pkgroot, "macro_pkg")
        os.makedirs(pkgdir)
        open(os.path.join(pkgdir, "__init__.py"), "w", encoding="utf-8").close()
        with open(os.path.join(pkgdir, "native_pure.py"), "w", encoding="utf-8") as f:
            f.write("from narwhal3d_native_pure import _native_macro\n")
        shutil.copyfile(os.path.join(ROOT, "narwhal3d", "macro.py"), os.path.join(pkgdir, "macro.py"))
        sys.path.insert(0, pkgroot)
        try:
            import macro_pkg.macro as prod_pkg
            assert prod_pkg.__package__ == "macro_pkg"
            assert prod_pkg.native_pure._native_macro is NAT._native_macro
            assert prod_pkg.tokenize("! _Line")[0] == {"kind": "cancel"}
        finally:
            sys.path.remove(pkgroot)
            for name in ("macro_pkg", "macro_pkg.macro", "macro_pkg.native_pure"):
                sys.modules.pop(name, None)
    finally:
        shutil.rmtree(pkgroot, ignore_errors=True)


@check("short, long, big, and lossless macros route to Rust with tuple prefixes")
def _():
    _reset()
    before = NAT._native_macro_calls
    assert tokenize("_Line") == [{"kind": "command", "name": "Line", "dash": False, "underscore": True, "transparent": False}]
    assert NAT._native_macro_calls == before + 1

    long_macro = ("! _Line _Pause 0,0 _Enter " * 10).strip()
    got = tokenize(long_macro, lossless=True)
    assert NAT._native_macro_calls == before + 2
    assert any("prefixes" in s for s in got)
    for step in got:
        if "prefixes" in step:
            assert isinstance(step["prefixes"], tuple), step

    big_macro = ("! _Line _Pause 0,0 _Enter '*Zoom -_SelName \"A 01\" _Mode=_Shaded _Points=10 " * 60).strip()
    assert isinstance(tokenize(big_macro), list)
    assert NAT._native_macro_calls == before + 3
    assert tokenize("_3Point") == [{"kind": "text", "value": "_3Point"}]
    assert tokenize("") == []


@check("non-string macro raises MacroError with exact message and counter unmoved")
def _():
    _reset()
    before = NAT._native_macro_calls
    for bad in (None, 5, ["_Move"], b"_Move", 3.5, object(), False):
        try:
            tokenize(bad)
            raise AssertionError("expected MacroError for %r" % (bad,))
        except MacroError as exc:
            assert str(exc) == "a macro is a string; got %s" % type(bad).__name__, str(exc)
    assert NAT._native_macro_calls == before


@check("over-1MiB, missing/stale library, None adapter, and malformed JSON refuse cleanly")
def _():
    _reset()
    before = NAT._native_macro_calls
    try:
        tokenize("a" * ((1 << 20) + 1))
        raise AssertionError("expected RuntimeError for >1 MiB")
    except RuntimeError:
        pass
    assert NAT._native_macro_calls == before

    real_env = os.environ.get("NARWHAL_PURE_CORE")
    stale = os.path.join(tempfile.gettempdir(), "native_macro_stale_smoke.so")
    with open(stale, "w", encoding="utf-8") as f:
        f.write("not a shared object\n")
    try:
        for bad_path in (os.path.join(tempfile.gettempdir(), "no_such_macro_lib.so"), stale):
            os.environ["NARWHAL_PURE_CORE"] = bad_path
            _reset()
            assert NAT._macro_binding() is None
            before = NAT._native_macro_calls
            try:
                tokenize("! _Line")
                raise AssertionError("expected RuntimeError for %s" % bad_path)
            except RuntimeError:
                pass
            assert NAT._native_macro_calls == before
    finally:
        if real_env is None:
            os.environ.pop("NARWHAL_PURE_CORE", None)
        else:
            os.environ["NARWHAL_PURE_CORE"] = real_env
        if os.path.exists(stale):
            os.remove(stale)
        _reset()

    real_macro = NAT._native_macro
    NAT._native_macro = lambda *a, **k: None
    try:
        before = NAT._native_macro_calls
        try:
            tokenize("! _Line")
            raise AssertionError("expected RuntimeError when adapter returns None")
        except RuntimeError:
            pass
        assert NAT._native_macro_calls == before
    finally:
        NAT._native_macro = real_macro
        _reset()

    payload = b'[{"kind":"command","name":"Move","dash":0,"underscore":true,"transparent":false}]'
    real_binding = NAT._macro_binding

    def encode_fn(_text, _length, _flag, out, out_len):
        ctypes.memmove(out, payload, out_len)
        return 0

    NAT._macro_binding = lambda: (lambda _t, _l, _f: len(payload), encode_fn)
    try:
        before = NAT._native_macro_calls
        assert NAT._native_macro("_Move", False) is None
        try:
            tokenize("_Move")
            raise AssertionError("expected RuntimeError for malformed JSON")
        except RuntimeError:
            pass
        assert NAT._native_macro_calls == before
    finally:
        NAT._macro_binding = real_binding
        _reset()


failed = 0
for name, status, detail in results:
    print(f"[{status}] {name}" + (f"  -- {detail}" if detail else ""))
    if status == "FAIL":
        failed += 1
print(f"\n{len(results) - failed}/{len(results)} passed")
sys.exit(1 if failed else 0)
