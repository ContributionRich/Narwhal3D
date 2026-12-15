#!/usr/bin/env python3
"""Host-adapter smoke and fault contract for native_unit_table.py & units.py."""
import ctypes as C, gc, importlib.util as iu, os, pathlib as pl, struct, sys, types, weakref
from unittest import mock

R = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
LIB = os.environ.setdefault("NARWHAL_PURE_CORE", os.path.join(R, "native/pure_core/target/x86_64-unknown-linux-gnu/release/libnarwhal_pure_core.so"))
pkg = types.ModuleType("narwhal3d"); pkg.__path__ = [os.path.join(R, "narwhal3d")]; sys.modules["narwhal3d"] = pkg


def load(name, ev=None, se=False):
    if se: os.environ.pop("NARWHAL_PURE_CORE", None) if ev is None else os.environ.__setitem__("NARWHAL_PURE_CORE", ev)
    mn = f"narwhal3d.{name}"; sys.modules.pop(mn, None)
    s = iu.spec_from_file_location(mn, os.path.join(R, "narwhal3d", f"{name}.py"))
    m = iu.module_from_spec(s); sys.modules[mn] = m; setattr(pkg, name, m)
    try: s.loader.exec_module(m)
    except BaseException: sys.modules.pop(mn, None); raise
    return m


class _Fn:
    def __init__(self, f): self.argtypes = self.restype = None; self._f = f
    def __call__(self, *a): return self._f(*a)


class _Lib:
    def __init__(self, abi=1, call=None):
        self.narwhal_pure_core_abi_version = _Fn(lambda: abi)
        self.narwhal_pure_core_unit_table = _Fn(call or (lambda *a: 0))


NR = "not replayed"
_F = {
    "status": (10, 2, 5, b"", (), None, 0, ("pass-1", NR)),
    "capacity": (10, 1000, -3, b"", (), None, 0, ("out of range", NR)),
    "count_zero": (10, 0, -3, b"", (), None, 0, ("count", "out of range")),
    "nonfinite": (3, 2, -3, b"A\nB", (1.0, float("inf")), None, 0, ("non-finite", NR)),
    "dup": (3, 2, -3, b"A\nA", (1.0, 1.0), None, 0, ("duplicate", NR)),
    "empty": (2, 2, -3, b"A\n", (1.0, 1.0), None, 0, ("empty name", NR)),
    "schema": (3, 2, -3, b"A\nB", (1.0, 1.0), (99, 99), 0, ("schema mismatch", NR)),
    "pass2_rc": (3, 2, -3, b"A\nB", (1.0, 1.0), None, 7, ("pass-2", NR)),
}


def _mock(flt):
    if flt == "stale": return _Lib(2)
    l1, c1, r1, p2, v2, s2, r2, _ = _F[flt]
    def call(ns, nc, vs, vc, onl, oc):
        w = lambda p, v: setattr(C.cast(p, C.POINTER(C.c_uint64)).contents, "value", v)
        if ns is None: w(onl, l1); w(oc, c1); return r1
        for i, b in enumerate(p2): ns[i] = b
        for i, v in enumerate(v2): vs[i] = v
        w(onl, s2[0] if s2 else len(p2)); w(oc, s2[1] if s2 else len(v2)); return r2
    return _Lib(1, call)
B = {n: struct.unpack("!d", bytes.fromhex(v))[0] for n, v in (l.split() for l in (pl.Path(R) / "native/pure_core/tests/fixtures/unit_table.txt").read_text().splitlines())}
checks = []
def chk(ok, lbl): checks.append((bool(ok), lbl)); print(f"  {'ok  ' if ok else 'FAIL'} {lbl}")
a = load("native_unit_table", LIB, 1); r1 = a.unit_table()
chk(r1["status"] == "ok" and r1["schema"] == (24, 245, 192) and r1["table"] == B and list(r1["table"]) == list(B), "real lib")
r1["table"]["Inches"] = 999.0; hits = [0, 0]
with mock.patch.object(pl.Path, "expanduser", side_effect=lambda *x, **k: hits.__setitem__(0, 1)), \
     mock.patch.object(pl.Path, "resolve", side_effect=lambda *x, **k: hits.__setitem__(1, 1)):
    r2 = a.unit_table()
chk(r2["table"]["Inches"] == 25.4 and r1 is not r2 and a._binding.signature == ("env", LIB) and hits == [0, 0], "warm path")
old = a._binding; ref = weakref.ref(old.library); a._binding = None; gc.collect()
chk(ref() is not None, "CDLL retained"); del old; gc.collect()
u = load("units", LIB, 1)
chk(u.UNIT_SCALE_SOURCE == "rust" and u.UNIT_SCALE_MM == B and list(u.UNIT_SCALE_MM) == list(B)
    and all(u.unit_scale_mm(n) == mm for n, mm in B.items()) and len(u.UNIT_MEMBERS) == 27
    and all(u.convert(v, x, y) == e for v, x, y, e in [(2.5, "Millimeters", "Inches", 0.0984251968503937), (2.5, "Inches", "Millimeters", 63.5), (2.5, "Meters", "Millimeters", 2500.0)]), "units.py")
if os.path.isfile(os.path.join(R, "narwhal3d/native/libnarwhal_pure_core.so")):
    mp = load("native_unit_table", None, 1); rp = mp.unit_table()
    chk(rp["status"] == "ok" and mp._binding.signature == ("packaged", None), "packaged")
for ev, need in ((os.path.join(R, "no.so"), (NR,)), ("", ("empty", NR)), ("<packaged>", (NR,))):
    m = load("native_unit_table", ev, 1)
    try: m.unit_table(); ok = False
    except RuntimeError as e: ok = all(s in str(e).lower() for s in need) and m._binding is None
    chk(ok, f"env {ev!r}")
for flt, need in [("stale", ("stale rust core abi",))] + [(k, v[7]) for k, v in _F.items()]:
    m = load("native_unit_table", LIB, 1)
    with mock.patch("ctypes.CDLL", return_value=_mock(flt)):
        try: m.unit_table(); ok = False
        except RuntimeError as e: ok = all(s in str(e).lower() for s in need)
    chk(ok, f"fault {flt}")

os.environ["NARWHAL_PURE_CORE"] = LIB
bad = sum(not ok for ok, _ in checks); print(f"\n{len(checks) - bad}/{len(checks)} passed")
raise SystemExit(1 if bad else 0)
