"""Host boundary suite for required SVG owned ABI 14 (narwhal3d/svgpath.py).
Parsing, geometry, arcs, and golden corpus live in native/pure_core/tests/svgpath_golden.rs.
"""
import argparse, ctypes as C, importlib.util, math, os, shutil, sys, tempfile, threading
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
ap = argparse.ArgumentParser()
ap.add_argument('--candidate', type=Path, default=ROOT / 'narwhal3d/svgpath.py')
ap.add_argument('--library', type=Path)
opt = ap.parse_args()
if opt.library: os.environ['NARWHAL_PURE_CORE'] = str(opt.library.resolve())

def _load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    mod = importlib.util.module_from_spec(spec); sys.modules[name] = mod; spec.loader.exec_module(mod)
    return mod

svg = _load('svgpath_primary_test', opt.candidate)
compat = _load('svgpath_legacy_compat', ROOT / 'narwhal3d/native_pure.py')
RETIRED_COMPAT = ('_svgpath_binding', '_native_svgpath', '_validate_svgpath_json', '_cached_svgpath_json',
    '_valid_svgpath_json', '_svgpath_packed_binding', '_valid_svgpath_packed', '_native_svgpath_packed',
    '_svg_import_native_active', '_svg_packed_native_active', '_SVG_NATIVE_MIN_CHARS', '_SVG_IMPORT_NATIVE_MIN_CHARS')
N = svg._adapter() if hasattr(svg, '_adapter') else svg if hasattr(svg, '_required_binding') else svg.native_svgpath
parse_path, po, results = svg.parse_path, patch.object, []

def check(name):
    def deco(fn):
        try: fn(); results.append((name, 'PASS', ''))
        except Exception as exc: results.append((name, 'FAIL', repr(exc)))
    return deco

def _out(fn, *a):
    try: return 'ok', fn(*a)
    except Exception as exc: return type(exc).__name__, str(exc)

@check('wrapper shares one adapter without bypass and loads without bpy')
def _():
    assert 'bpy' not in sys.modules and callable(getattr(svg, '_adapter', None))
    assert svg._adapter() is N and _load('svgpath_primary_again', opt.candidate)._adapter() is N
    s = object()
    with po(N, 'parse_path', return_value=s) as fwd:
        assert svg.parse_path('M0 0') is s; fwd.assert_called_once_with('M0 0')
    for t in ('', 'M0 0', 'L'):
        with po(N, 'parse_path', side_effect=RuntimeError('bypass')) as fwd:
            assert _out(svg.parse_path, t) == ('RuntimeError', 'bypass'); fwd.assert_called_once_with(t)

@check('primary ABI 1/14 schema and semantic counter')
def _():
    r = N._required_binding()
    assert callable(r.function) and r.library is not None
    b = N._native_svgpath_calls; got = parse_path('M 0 0 L 10 0 Z')
    assert N._native_svgpath_calls == b + 1 and len(got) == 1 and type(got[0]['closed']) is bool and got[0]['closed']
    assert len(got[0]['beziers']) == 2 and all(isinstance(z, tuple) and len(z) == 4 and all(isinstance(q, tuple) and len(q) == 2 for q in z) for z in got[0]['beziers'])

@check('exact ValueError presentation and non-string TypeError admission')
def _():
    bounds = 'SVG path exceeds finite geometry safety bounds (OURS)'
    for t, m in (('1', "unexpected number 1.0 outside a command"), ('L 10', "command L before any moveto (M)"),
                 ('M 0 0 L 10', "command L needs 2 params, got 1"), ('M 0 0 5 L 1 2', "command M needs 2 params, got 1"),
                 ('+', "could not convert string to float: '+'"), ('M0 0L² 1', "could not convert string to float: '²'"), ('M1e999 0', bounds)):
        b = N._native_svgpath_calls; assert _out(parse_path, t) == ('ValueError', m) and N._native_svgpath_calls == b + 1
    assert _out(parse_path, 'M' * ((1 << 20) + 1)) == ('ValueError', bounds)
    for v in (b'', []):
        b = N._native_svgpath_calls; assert parse_path(v) == [] and N._native_svgpath_calls == b
    for v, m in ((5, "object of type 'int' has no len()"), (None, "object of type 'NoneType' has no len()"),
                 (b'M0 0', "'in <string>' requires string as left operand, not int"), ([1], "'in <string>' requires string as left operand, not int")):
        b = N._native_svgpath_calls; assert _out(parse_path, v) == ('TypeError', m) and N._native_svgpath_calls == b

@check('warm cache, concurrent cold misses, env switch, and packaged paths')
def _():
    lib, _ = N._load(); explicit = os.environ.get('NARWHAL_PURE_CORE') or lib._name
    with po(N, '_binding', None), po(N.C, 'CDLL', wraps=C.CDLL) as ld:
        bar = threading.Barrier(12)
        with ThreadPoolExecutor(max_workers=12) as pool:
            outs = list(pool.map(lambda _: (bar.wait(), N.parse_path('M0 0L1 2'))[1], range(12)))
        assert ld.call_count == 1 and all(o == outs[0] for o in outs)
        rec = N._required_binding()
        with po(N, 'Path', side_effect=AssertionError('warm Path')), po(N, '_lock', None):
            N.parse_path(''); assert rec is N._required_binding()
        assert ld.call_count == 1
        with tempfile.TemporaryDirectory(ignore_cleanup_errors=(sys.platform == 'win32')) as d:
            other = Path(d) / ('other.dll' if sys.platform == 'win32' else 'other.so')
            try: other.symlink_to(Path(explicit).resolve())
            except OSError: shutil.copy2(Path(explicit).resolve(), other)
            with patch.dict(os.environ, NARWHAL_PURE_CORE=str(other)):
                nw = N._required_binding()
                assert nw.signature == ('env', str(other)) and nw is not rec and rec.library is not None
                N.parse_path('M0 0')
            N.parse_path('M0 0'); assert ld.call_count == 3
    class Lib:
        def __init__(self, core=1, owned=14):
            self.narwhal_pure_core_abi_version = lambda: core
            self.narwhal_pure_core_svgpath_owned_version = lambda: owned
            self.narwhal_pure_core_svgpath_owned = lambda *a: 0
    for plat, suf in (('linux', 'libnarwhal_pure_core.so'), ('darwin', 'libnarwhal_pure_core.dylib'), ('win32', 'narwhal_pure_core.dll')):
        with patch.dict(os.environ):
            os.environ.pop('NARWHAL_PURE_CORE', None)
            with po(N, '_binding', None), po(N.sys, 'platform', plat), po(N.C, 'CDLL', return_value=Lib()) as ld:
                assert N._required_binding().signature == ('packaged', None)
                assert Path(ld.call_args.args[0]) == Path(N.__file__).resolve().parent / 'native' / suf
    for core, owned in ((2, 14), (1, 13)):
        with po(N, '_binding', None), po(N.C, 'CDLL', return_value=Lib(core, owned)):
            assert _out(N._required_binding)[0] == 'RuntimeError'

@check('unicode qualification, buffer encoding, cache bound, and output budget')
def _():
    with po(N.unicodedata, 'unidata_version', '16.0.0'):
        assert 'Unicode' in _out(N.parse_path, 'M0 0')[1]
    assert list(N._buffer('𝟚\ud800١')) == [0x1d7da, 0xd800, 0x661] and N._array_type.cache_info().maxsize <= 128
    def big(t, l, pts, n, o, m, f, fc, rep, err):
        rep[0], rep[1] = (64 << 20) // 8 + 8, 1; assert rep[0] < 64 * l; return 1
    with po(N, '_load', return_value=(object(), big)), po(N, '_allocate_output', side_effect=AssertionError('alloc')) as al:
        k, msg = _out(N.parse_path, 'x' * 200000); assert k == 'RuntimeError' and 'output sizes' in msg; al.assert_not_called()

@check('missing/stale core, call failures, error fields, and fault reports refuse')
def _():
    with patch.dict(os.environ, NARWHAL_PURE_CORE='/not/a/svg/core.so'):
        for t in ('', 'M0 0L1 2', 'L 10'):
            b = N._native_svgpath_calls; assert _out(parse_path, t)[0] == 'RuntimeError' and N._native_svgpath_calls == b
    for phase in ('query', 'write'):
        for exc in (OSError('call failed'), C.ArgumentError('call failed')):
            def fail(t, l, pts, n, o, m, f, fc, c, e):
                if phase == 'query' or pts is not None: raise exc
                c[0], c[1] = 8, 1; return 1
            b = N._native_svgpath_calls
            with po(N, '_load', return_value=(object(), fail)): assert _out(parse_path, 'M0 0L1 2')[0] == 'RuntimeError'
            assert N._native_svgpath_calls == b
    for mode in ('status', 'size', 'error', 'dirty', 'counts', 'offset', 'flag', 'finite', 'changed'):
        def bad(t, l, pts, n, o, m, f, fc, c, ep):
            e = C.cast(ep, C.POINTER(N._Error)).contents
            if mode == 'status': return -99
            if mode == 'size': c[0] = 3; return 1
            if mode == 'error': e.kind = 99; return 2
            c[0], c[1] = 8, 1
            if mode == 'dirty': e.value = 1
            if mode == 'counts': e.kind = 5; return 2
            if pts is None: return 1
            if mode == 'offset': o[0] = 1
            if mode == 'flag': f[0] = 2
            if mode == 'finite': pts[0] = math.inf
            if mode == 'changed': c[0] = 0
            return 0
        b = N._native_svgpath_calls
        with po(N, '_load', return_value=(object(), bad)): assert _out(parse_path, 'M0 0L1 2')[0] == 'RuntimeError', mode
        assert N._native_svgpath_calls == b
    vs = [N._Error(kind=1, value=1), N._Error(kind=2, command=ord('L')), N._Error(kind=3, command=ord('L'), expected=2, actual=1),
          N._Error(kind=4, start=0, end=1), N._Error(kind=5)]
    used = [{'kind', 'value'}, {'kind', 'command'}, {'kind', 'command', 'expected', 'actual'}, {'kind', 'start', 'end'}, {'kind'}]
    for base, fs in zip(vs, used):
        assert isinstance(N._error_exception(base, '²'), ValueError)
        for nm, _ in N._Error._fields_:
            if nm in fs: continue
            e = N._Error.from_buffer_copy(base); setattr(e, nm, 1); assert _out(N._error_exception, e, '²')[0] == 'RuntimeError'
    for k in (2, 3, 4, 5):
        e = N._Error.from_buffer_copy(vs[k - 1]); e.value = -0.0; assert _out(N._error_exception, e, '²')[0] == 'RuntimeError'
    for v in (math.inf, math.nan): assert _out(N._error_exception, N._Error(kind=1, value=v), '1')[0] == 'RuntimeError'
    for phase in ('query', 'write'):
        for fld, _ in N._Error._fields_:
            def dirty(t, l, pts, n, o, m, f, fc, c, ep):
                c[0], c[1] = 8, 1
                if phase == 'query' or pts is not None: setattr(C.cast(ep, C.POINTER(N._Error)).contents, fld, 1)
                return 1 if pts is None else 0
            b = N._native_svgpath_calls
            with po(N, '_load', return_value=(object(), dirty)): assert _out(parse_path, 'M0 0L1 2')[0] == 'RuntimeError'
            assert N._native_svgpath_calls == b

@check('retired legacy JSON and packed SVG routes remain absent')
def _():
    assert all(not hasattr(compat, k) for k in RETIRED_COMPAT)
    assert not hasattr(svg, '_subpaths_from_packed') and not hasattr(svg, '_subpaths_from_json') and not hasattr(N, '_subpaths_from_json')

failed = sum(s == 'FAIL' for _, s, _ in results)
for name, status, detail in results: print(f'[{status}] {name}' + (f' -- {detail}' if detail else ''))
print(f'\n{len(results)-failed}/{len(results)} passed')
sys.exit(1 if failed else 0)
