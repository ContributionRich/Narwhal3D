"""Host-adapter smoke for the checked native macro planner. Pure Python, no bpy.

Computational, casefold, refusal-corpus, and raw-ABI qualification live in
``native/pure_core/tests/macro_golden.rs``. This suite keeps only Python-host
checks: public API surface, retired legacy routes/converters, real-library
call-count routing with no-Python-replay guards, tuple prefixes, typed exception
mapping, ``build_plan`` compatibility, input bounds, and missing/stale/malformed
reply refusals.
"""
import ctypes
import importlib.util
import os
import shutil
import sys
import tempfile
import types
from contextlib import ExitStack, contextmanager
from unittest.mock import Mock, patch

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
LIB_NAME = ("narwhal_pure_core.dll" if sys.platform == "win32" else
            "libnarwhal_pure_core.dylib" if sys.platform == "darwin" else
            "libnarwhal_pure_core.so")


def _ensure_lib():
    for cand in (
        os.environ.get("NARWHAL_PURE_CORE", ""),
        os.path.join(ROOT, "narwhal3d", "native", LIB_NAME),
        os.path.join(ROOT, "native", "pure_core", "target", "x86_64-unknown-linux-gnu", "release", LIB_NAME),
        os.path.join(ROOT, "native", "pure_core", "target", "release", LIB_NAME),
    ):
        if cand and os.path.isfile(cand):
            return cand
    raise RuntimeError("Required current macro planner library missing; no test-time build")


_LIB = _ensure_lib()
os.environ["NARWHAL_PURE_CORE"] = _LIB


def _load(name, filename):
    spec = importlib.util.spec_from_file_location(name, os.path.join(ROOT, "narwhal3d", filename))
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


macro = _load("narwhal_native_test_macro_for_plan", "macro.py")
sys.modules["macro"] = macro
plan_mod = _load("narwhal_native_test_macro_plan", "macro_plan.py")
plan_macro = plan_mod.plan_macro
MacroPlanError = plan_mod.MacroPlanError
NonNestableCommandError = plan_mod.NonNestableCommandError
native = plan_mod._native_macro_plan_adapter()
compat = macro.native_pure
results = []
TMP = tempfile.mkdtemp(prefix="native_macro_plan_")


def check(name):
    def deco(fn):
        try:
            fn()
            results.append((name, "PASS", ""))
        except Exception as error:  # noqa: BLE001
            results.append((name, "FAIL", repr(error)))
    return deco


def _reset():
    native._reset_for_tests()
    compat._reset_for_tests()


def _raises(kind, fn):
    try:
        fn()
    except kind as error:
        return error
    raise AssertionError("expected " + kind.__name__)


@contextmanager
def _no_python_replay():
    with ExitStack() as stack:
        for module, name in ((plan_mod, "tokenize"), (plan_mod, "build_plan"), (macro, "tokenize")):
            stack.enter_context(patch.object(
                module, name, side_effect=AssertionError("Python replay: " + name), create=True))
        yield


@contextmanager
def _library_path(path):
    with patch.dict(os.environ, {"NARWHAL_PURE_CORE": path}):
        _reset()
        try:
            yield
        finally:
            _reset()


@check("public surface, required checked ABI, and retired legacy routes/converters")
def _():
    assert "bpy" not in sys.modules
    assert callable(plan_mod.plan) and issubclass(MacroPlanError, ValueError)
    assert issubclass(NonNestableCommandError, MacroPlanError)
    assert callable(native._checked_binding())
    assert plan_mod._native_macro_plan_adapter() is native and compat is not native
    for name in ("_macro_plan_binding", "_native_macro_plan", "_macro_plan_packed_binding",
                 "_native_macro_plan_packed", "_macro_plan_packed_native_active"):
        assert not hasattr(compat, name), name
    for name in ("_actions_from_json", "_actions_from_packed"):
        assert not hasattr(plan_mod, name), name


@check("empty, short, long, and >ceiling strings route to checked Rust with tuple prefixes")
def _():
    _reset()
    long_macro = ("! _Line _Pause 0,0 _Enter " * 8).strip()
    real = native._checked_binding()
    calls = []

    def counted(*args):
        calls.append(args)
        return real(*args)

    with patch.object(native, "_checked_binding", return_value=counted), _no_python_replay():
        for text in ("", "_Line", long_macro, "_Line " * 1000, "! '-_Zoom", "'_ſnap"):
            before = native._native_macro_plan_calls
            count_before = len(calls)
            actions = plan_macro(text)
            assert native._native_macro_plan_calls > before, text
            assert native._native_macro_plan_calls - before == len(calls) - count_before
            if text in ("", "_Line"):
                assert len(calls) - count_before == 1
            for action in actions:
                if "prefixes" in action:
                    assert isinstance(action["prefixes"], tuple), action
    assert native._native_macro_plan_calls == len(calls)
    assert plan_macro("! '-_Zoom") == [
        {"action": "cancel", "prefixes": ("!",)},
        {"action": "command", "name": "Zoom", "prefixes": ("'", "-", "_"),
         "dash": True, "underscore": True, "transparent": True},
    ]


@check("typed refusals, first-error order, and non-string admission")
def _():
    _reset()
    with _no_python_replay():
        err = _raises(NonNestableCommandError, lambda: plan_macro("'_Box"))
        assert "Box" in str(err)
        _raises(MacroPlanError, lambda: plan_macro("=value"))
        _raises(MacroPlanError, lambda: plan_macro("=value '_Box"))
        err2 = _raises(NonNestableCommandError, lambda: plan_macro("'_Box =value"))
        assert "Box" in str(err2)
    for text, code, name in (("'_Box", -4, "Box"), ("=value", -5, None),
                             ("=value '_Box", -5, None), ("'_Box =value", -4, "Box")):
        err = _raises(native.NativeMacroPlanError, lambda: native.plan_macro(text))
        assert (err.code, err.name) == (code, name)

    _reset()
    for bad in (None, 3, False, [], b"Zoom"):
        with _no_python_replay():
            _raises(MacroPlanError, lambda: plan_macro(bad))
    assert native._native_macro_plan_calls == 0


@check("public build_plan(tokens) stays separate and refuses invalid tokens")
def _():
    _reset()
    tokens = [{"kind": "cancel"}, {"kind": "command", "name": "Zoom", "dash": True,
              "underscore": True, "transparent": True, "prefixes": ("'", "-", "_")}]
    with patch.object(native, "plan_macro", side_effect=AssertionError("called string planner")):
        got = plan_mod.build_plan(tokens)
        assert got[0]["action"] == "cancel" and got[1]["name"] == "Zoom"
        for bad in (None, 5, "not-a-token-list", [{"kind": "future"}]):
            _raises(MacroPlanError, lambda: plan_mod.build_plan(bad))
    assert native._native_macro_plan_calls == 0


@check("input bounds, missing/stale/absent library, and untrusted replies refuse cleanly")
def _():
    for bad in ("a" * ((1 << 20) + 1), "\ud800"):
        _raises(RuntimeError, lambda: plan_macro(bad))

    empty = os.path.join(TMP, "empty.so")
    with open(empty, "wb"):
        pass
    for path in (os.path.join(TMP, "missing.so"), empty):
        with _library_path(path), _no_python_replay():
            assert native._checked_binding() is None
            for text in ("", "_Line", "'_Box", "=value"):
                _raises(RuntimeError, lambda: plan_macro(text))
            assert native._native_macro_plan_calls == 0

    for fake in (
        types.SimpleNamespace(narwhal_pure_core_abi_version=Mock(return_value=999),
                              narwhal_pure_core_macro_plan_checked=Mock()),
        types.SimpleNamespace(narwhal_pure_core_abi_version=Mock(return_value=1)),
    ):
        with _library_path(_LIB), patch.object(native.ctypes, "CDLL", return_value=fake), _no_python_replay():
            _raises(RuntimeError, lambda: plan_macro("_Zoom"))
            assert native._native_macro_plan_calls == 0

    with patch.object(native, "_checked_binding", return_value=None), _no_python_replay():
        _raises(RuntimeError, lambda: plan_macro("_Zoom"))

    def make(status, needed, payload=b""):
        def call(_t, _l, out, cap, out_needed):
            ctypes.cast(out_needed, ctypes.POINTER(ctypes.c_int64))[0] = needed
            if payload and cap >= len(payload):
                ctypes.memmove(out, payload, len(payload))
            return status
        return call

    malformed = b'[{"action":"command","name":"Zoom","prefixes":["_"],"dash":0,"underscore":true,"transparent":false}]'
    for fn in (make(0, 8, b"not json"), make(0, 2, b"{}"), make(0, len(malformed), malformed),
               make(-1, 2, b"[]"), make(0, 0, b"[]"), make(1, 1, b""), make(1, 1 << 60),
               make(0, -1), make(0, 1 << 60), make(-4, 2, b"{}"), make(-4, 2, b'""'),
               make(-4, 2, b"[]"), make(-5, 1), make(-2, 0), make(0, 3, b"[0]"), make(0, 2, b"\xff\xff")):
        with patch.object(native, "_checked_binding", return_value=fn), _no_python_replay():
            _raises(RuntimeError, lambda: plan_macro("_Zoom"))

    def bad_retry(_t, _l, _o, cap, needed):
        ctypes.cast(needed, ctypes.POINTER(ctypes.c_int64))[0] = 1500 if cap < 1500 else 1499
        return 1 if cap < 1500 else 0

    with patch.object(native, "_checked_binding", return_value=bad_retry), _no_python_replay():
        _raises(RuntimeError, lambda: plan_macro("Zoom"))


failed = 0
for name, status, detail in results:
    print(f"[{status}] {name}" + (f"  -- {detail}" if detail else ""))
    if status == "FAIL":
        failed += 1
shutil.rmtree(TMP, ignore_errors=True)
print(f"\n{len(results) - failed}/{len(results)} passed")
sys.exit(1 if failed else 0)
