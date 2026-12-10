"""Native-only Join-chain host-adapter smoke: ABI boundary, delegate mapping, and key identity.

All 9429 golden oracle cases and direct C ABI numeric/boundary refusals live in Rust
(`joinchain_golden.rs`, `curve_construction_host_cases.rs`). This trimmed suite retains
every Python-only host contract (binding discovery, call counter, empty input, marshalling
refusals, packed validator strictness, missing/stale library, arbitrary Python key identity,
`Chain` class contract, `joinable()`, and tampered-native mutation check).
"""
import argparse
from contextlib import contextmanager
import ctypes
import importlib.util
import math
import os
import sys
import tempfile

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--module", default="narwhal3d/joinchain.py")
parser.add_argument("--library")
args = parser.parse_args()
if args.library:
    os.environ["NARWHAL_PURE_CORE"] = os.path.abspath(args.library)
_LIB = os.environ.get("NARWHAL_PURE_CORE") or os.path.join(
    ROOT, "narwhal3d", "native", "libnarwhal_pure_core.so")
if not _LIB or not os.path.isfile(_LIB):
    raise RuntimeError("Required qualified Join library missing; no test-time build")
os.environ["NARWHAL_PURE_CORE"] = _LIB


def _load(name, path):
    spec = importlib.util.spec_from_file_location(name, os.path.join(ROOT, path))
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


jc = _load("narwhal_native_test_joinchain", args.module)
native = jc._native_joinchain()
results = []
TMP = tempfile.TemporaryDirectory(prefix="native_joinchain_")


def check(name):
    def deco(fn):
        try:
            fn()
            results.append((name, "PASS", ""))
        except Exception as exc:  # noqa: BLE001
            results.append((name, "FAIL", repr(exc)))
    return deco


def _reset():
    if native is not None:
        native._reset_for_tests()


def norm(chains):
    return [(tuple(c.members), c.closed, tuple(c.start), tuple(c.end)) for c in chains]


@contextmanager
def patch(obj, name, value):
    real = getattr(obj, name)
    setattr(obj, name, value)
    try:
        yield
    finally:
        setattr(obj, name, real)


def refused(segs, tolerance=1e-5):
    before = native._native_joinchain_calls
    try:
        jc.chains(segs, tolerance)
    except RuntimeError:
        pass
    else:
        raise AssertionError("native-only wrapper must raise RuntimeError")
    assert native._native_joinchain_calls == before


def ordered(n):
    return [(f"k{i}", (float(i), 0.0, 0.0), (float(i + 1), 0.0, 0.0)) for i in range(n)]


def disjoint(n):
    return [(f"k{i}", (float(i), 0.0, 0.0), (float(i) + 0.5, 0.0, 0.0)) for i in range(n)]


@check("native library discovered and joinchain ABI resolves")
def _():
    assert native is not None and callable(native._joinchain_binding())
    assert hasattr(native, "_native_joinchain_calls")


@check("nonempty sizes route through native under either flag and partition")
def _():
    _reset()
    for n in (1, 2, 10, 512):
        segs = [(i, (float(i), 0.0, 0.0), (float(i + 1), 0.0, 0.0)) for i in range(n)]
        for flag in (False, True):
            before = native._native_joinchain_calls
            got = norm(jc.chains(segs, 1e-5, _force_native=flag))
            assert native._native_joinchain_calls == before + 1
            assert sorted(k for c in got for k, _ in c[0]) == list(range(n))


@check("empty input verifies binding without invoking n=0 ABI")
def _():
    _reset()
    binding = native._joinchain_binding()
    seen = []
    before = native._native_joinchain_calls
    with patch(native, "_joinchain_binding", lambda: (seen.append(True), binding)[1]), \
            patch(native, "_native_joinchain", lambda *a, **k: (_ for _ in ()).throw(AssertionError("called"))):
        assert jc.chains([], 1e-5) == []
    assert seen and native._native_joinchain_calls == before
    with patch(native, "_joinchain_binding", lambda: None):
        refused([])


@check("Python marshalling and invalid numeric inputs fail closed")
def _():
    _reset()
    for tol in (-1.0, math.nan, math.inf, -math.inf):
        refused(ordered(2), tol)
    for bad in (math.nan, math.inf, -math.inf):
        refused([("a", (bad, 0.0, 0.0), (1.0, 0.0, 0.0))])
        refused([("a", (0.0, 0.0, 0.0), (0.0, bad, 0.0))])
    try:
        jc.chains([("a", (1.0, 2.0), (3.0, 4.0))], 1e-5)
        raise AssertionError("accepted 2-tuple point")
    except RuntimeError as exc:
        assert "3-tuple" in str(exc) or "must be" in str(exc)
    refused([("a", ("x", 0.0, 0.0), (1.0, 0.0, 0.0))])
    refused([("a", (1.0, 0.0, 0.0))])


@check("failed ABI return, OSError, and None result fail closed without counting")
def _():
    _reset()
    for n in (1, 10):
        with patch(native, "_joinchain_binding", lambda: (lambda *a: -1)):
            refused(ordered(n))
        with patch(native, "_joinchain_binding", lambda: (lambda *a: (_ for _ in ()).throw(OSError("boom")))):
            refused(ordered(n))
        with patch(native, "_native_joinchain", lambda *a: None):
            try:
                jc.chains(ordered(n), 1e-5)
                raise AssertionError("accepted None")
            except RuntimeError as exc:
                assert "native" in str(exc).lower() or "fallback" in str(exc).lower()


@check("packed validator stays strict on all 13 malformed metadata cases")
def _():
    _reset()
    p = native._native_joinchain([0.0, 0.0, 0.0, 5.0, 0.0, 0.0], [1.0, 0.0, 0.0, 6.0, 0.0, 0.0], 1e-5)
    assert p is not None and len(p) == 9
    valid = lambda q: native._valid_joinchain_packed(q[0], q[7], q[8], q[1], q[2], q[3], q[4], q[5], q[6])
    assert valid(p)
    assert [c.keys for c in jc._chains_from_packed(disjoint(2), p)] == [("k0",), ("k1",)]
    for field, bad in (
        (1, [1, 1]), (1, [0, 2]), (2, [1, 0]), (2, [1, 2]), (3, [0, 2]),
        (5, [0, 0]), (5, [0, 2]), (6, [0, 2]), (7, 1), (8, 1),
        (4, ([0.0, 0.0],) * 5), (4, ([math.nan, 0.0],) * 6), (4, ([],) * 6),
    ):
        malformed = list(p)
        malformed[field] = bad
        assert not valid(malformed), (field, bad)
    before = native._native_joinchain_calls
    with patch(native, "_valid_joinchain_packed", lambda *a: False):
        assert native._native_joinchain([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], 1e-5) is None
        refused(ordered(1))
    assert native._native_joinchain_calls == before


@check("missing, unreadable, stale ABI and missing export fail closed")
def _():
    _reset()
    real_env = os.environ.get("NARWHAL_PURE_CORE")
    unreadable = os.path.join(TMP.name, "empty.so")
    open(unreadable, "wb").close()
    try:
        for path in (os.path.join(TMP.name, "missing.so"), unreadable):
            os.environ["NARWHAL_PURE_CORE"] = path
            _reset()
            assert native._joinchain_binding() is None
            refused(ordered(3))
            refused([])
        for version in (0, 1):
            _reset()
            lib = type("Lib", (), {"narwhal_pure_core_abi_version": staticmethod(lambda v=version: v)})()
            with patch(ctypes, "CDLL", lambda *a, l=lib: l):
                assert native._joinchain_binding() is None
                refused(ordered(3))
                refused([])
    finally:
        if real_env is None:
            os.environ.pop("NARWHAL_PURE_CORE", None)
        else:
            os.environ["NARWHAL_PURE_CORE"] = real_env
        _reset()


@check("arbitrary/repeated Python key identity, Chain contract, joinable, and tampered-native check")
def _():
    _reset()
    obj1, obj2, dup = object(), object(), object()
    res = jc.chains([(obj1, (0.0, 0.0, 0.0), (1.0, 0.0, 0.0)), (obj2, (1.0, 0.0, 0.0), (2.0, 0.0, 0.0))], 1e-5)
    assert len(res) == 1 and res[0].members[0][0] is obj1 and res[0].members[1][0] is obj2
    res_dup = jc.chains([(dup, (0.0, 0.0, 0.0), (1.0, 0.0, 0.0)), (dup, (1.0, 0.0, 0.0), (2.0, 0.0, 0.0))], 1e-5)
    assert len(res_dup) == 1 and all(k is dup for k, _ in res_dup[0].members)

    sq = jc.chains([
        ("a", (0.0, 0.0, 0.0), (5.0, 0.0, 0.0)), ("b", (5.0, 0.0, 0.0), (5.0, 5.0, 0.0)),
        ("c", (5.0, 5.0, 0.0), (0.0, 5.0, 0.0)), ("d", (0.0, 5.0, 0.0), (0.0, 0.0, 0.0)),
    ], 1e-5)[0]
    assert sq.closed is True and len(sq) == 4 and sq.keys == ("a", "b", "c", "d")
    assert sq.start == (0.0, 0.0, 0.0) and sq.end == (0.0, 0.0, 0.0)
    assert set(jc.Chain.__slots__) == {"members", "closed", "start", "end"}
    assert jc.TIE_BREAK_IS_SELECTION_ORDER is True

    j = jc.joinable([("a", (0.0, 0.0, 0.0), (1.0, 0.0, 0.0)),
                     ("b", (1.0, 0.0, 0.0), (2.0, 0.0, 0.0)),
                     ("c", (100.0, 0.0, 0.0), (101.0, 0.0, 0.0))], 1e-5)
    assert len(j) == 1 and j[0].keys == ("a", "b")

    # Tampered native result detection (RED -> restore -> GREEN).
    segs = ordered(4)
    baseline = norm(jc.chains(segs, 1e-5))
    real_fn = native._native_joinchain

    def _tampered(s, e, t):
        p = real_fn(s, e, t)
        if p is not None and len(p[5]) >= 2:
            p[5][0], p[5][1] = p[5][1], p[5][0]
        return p

    with patch(native, "_native_joinchain", _tampered):
        assert norm(jc.chains(segs, 1e-5)) != baseline
    assert norm(jc.chains(segs, 1e-5)) == baseline


failed = 0
for name, status, detail in results:
    print(f"[{status}] {name}" + (f"  -- {detail}" if detail else ""))
    failed += status == "FAIL"
print(f"\n{len(results) - failed}/{len(results)} passed")
TMP.cleanup()
sys.exit(1 if failed else 0)
