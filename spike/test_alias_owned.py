"""Host-adapter smoke for native alias grammar and live alias_table CRUD.

Grammar differential (5364 cases + representative/bound contracts) lives in
``native/pure_core/tests/alias_golden.rs``. This suite keeps only Python-host
coverage: real-library loading, ``narwhal3d/alias_table.py`` CRUD and native-only
AST check, falsy/non-string admission, pre-allocation 4096-codepoint bound,
ctypes reply validation, and missing/stale-library refusal.
"""
import argparse
import ast
import ctypes
import importlib.util
import os
from pathlib import Path
import sys
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]


def _load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    try:
        spec.loader.exec_module(module)
    except BaseException:
        sys.modules.pop(name, None)
        raise
    return module


def _default_library():
    explicit = os.environ.get('NARWHAL_PURE_CORE')
    if explicit:
        return Path(explicit).expanduser()
    suffix = ('narwhal_pure_core.dll' if sys.platform == 'win32' else
              'libnarwhal_pure_core.dylib' if sys.platform == 'darwin' else
              'libnarwhal_pure_core.so')
    for candidate in (
        ROOT / 'narwhal3d' / 'native' / suffix,
        ROOT / 'native' / 'pure_core' / 'target' / 'x86_64-unknown-linux-gnu' / 'release' / suffix,
        ROOT / 'native' / 'pure_core' / 'target' / 'release' / suffix,
    ):
        if candidate.is_file():
            return candidate
    return ROOT / 'narwhal3d' / 'native' / suffix


class AliasHostSmoke(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.native = _load('rust14_native_alias', ROOT / 'narwhal3d/native_alias.py')
        cls.live = _load('rust14_alias_live', ROOT / 'narwhal3d/alias_table.py')

    def _reply_fault(self, **fields):
        opts_vals = fields.pop('opts', ())

        def fault(*args):
            reply = ctypes.cast(args[3], ctypes.POINTER(self.native.AliasReply)).contents
            for k, v in fields.items():
                setattr(reply, k, v)
            if opts_vals:
                opts = ctypes.cast(args[5], ctypes.POINTER(ctypes.c_uint32))
                for i, val in enumerate(opts_vals):
                    opts[i] = val
            return 0
        return fault

    def test_live_routing_and_default_table_crud(self):
        for macro, expected in (
            ("'_Zoom _Extents", ("'", 'Zoom', ('Extents',))),
            ("Zoom A B", (None, 'Zoom', ('A', 'B'))),
            ("!!", (None, None, None)),
        ):
            self.assertEqual(self.native.parse_macro(macro), expected, macro)
            self.assertEqual(self.live.parse_macro(macro), expected, macro)

        self.assertEqual(len(self.live.ALIAS_TABLE), 22)
        for name, alias in self.live.ALIAS_TABLE.items():
            self.assertEqual((alias.prefix, alias.command, alias.options),
                             self.native.parse_macro(alias.macro), name)

        table = self.live.AliasTable()
        self.assertIsNotNone(table.lookup("Z"))
        self.assertIsNotNone(table.lookup("z"))
        for missing in ("nope", "", None):
            self.assertIsNone(table.lookup(missing))
        alias = table.create("MyTest", "'_Zoom _Extents")
        self.assertEqual((alias.name, alias.prefix, alias.command, alias.options),
                         ("MyTest", "'", "Zoom", ("Extents",)))
        self.assertIsNotNone(table.lookup("mytest"))
        with self.assertRaises(ValueError):
            table.create("MyTest", "'_Zoom")
        self.assertTrue(table.delete("mytest"))
        self.assertIsNone(table.lookup("mytest"))
        self.assertFalse(table.delete("mytest"))
        table.create("Temp", "_Undo")
        table.restore_defaults()
        self.assertIsNone(table.lookup("temp"))
        self.assertIsNotNone(table.lookup("U"))
        text = table.export_text()
        self.assertIn("Z='_Zoom", text)
        self.assertIn("U=_Undo", text)
        report = table.import_text("MyNew='_Zoom _Selected\n")
        self.assertTrue(report.ok)
        self.assertEqual(report.imported, ("MyNew",))
        self.assertIsNotNone(table.lookup("MyNew"))
        report2 = table.import_text("Z='_Zoom\n")
        self.assertFalse(report2.ok)
        self.assertIn("collision", " ".join(report2.collisions))
        self.assertFalse(table.import_text("bad name='_Zoom\n").ok)

    def test_native_call_count_and_admission(self):
        before = self.native._native_alias_calls
        cases = ["Zoom", "Zoom A", "'_Zoom", "invalid", "   ", " _", "!!"]
        for c in cases:
            self.native.parse_macro(c)
        self.assertEqual(self.native._native_alias_calls - before, len(cases))

        before = self.native._native_alias_calls
        for falsy in (None, 0, False, [], ''):
            self.assertEqual(self.native.parse_macro(falsy), (None, None, None))
        for non_str in (b'Zoom', 42, ['Zoom']):
            with self.assertRaises(TypeError):
                self.native.parse_macro(non_str)
        self.assertEqual(self.native._native_alias_calls, before)

    def test_bound_no_allocation_and_reply_admission(self):
        self.assertIsNotNone(self.native.parse_macro('a' * 4096)[1])
        record = []

        def trap(length):
            record.append(length)
            raise AssertionError('allocated %d' % length)

        with patch.object(self.native, '_array_type', trap):
            with self.assertRaisesRegex(RuntimeError, '4096'):
                self.native.parse_macro('a' * 4097)
        self.assertEqual(record, [])

        before = self.native._native_alias_calls
        faults = [
            ('Zoom', 'prefix start', dict(code=0, prefix_start=5, prefix_end=6, command_start=6, command_end=10)),
            ("'Zoom", 'prefix end', dict(code=0, prefix_end=2, command_start=2, command_end=6)),
            ("'Zoom", 'command span', dict(code=0, prefix_start=0, prefix_end=1, command_start=0, command_end=5)),
            ('Zoom A', 'option span 0', dict(code=0, command_start=0, command_end=4, option_count=1, opts=(6, 5))),
            ('Zoom A', 'option span 0', dict(code=0, command_start=0, command_end=4, option_count=1, opts=(5, 99))),
            ('Zoom A B C', 'option span 1', dict(code=0, command_start=0, command_end=4, option_count=2, opts=(5, 7, 6, 8))),
            ('Zoom A', 'option span 0', dict(code=0, command_start=0, command_end=4, option_count=1, opts=(2, 3))),
            ('Zoom', 'invalid code with command_end', dict(code=1, command_start=0, command_end=5)),
            ('Zoom A', 'option count', dict(code=0, command_start=0, command_end=4, option_count=999)),
            ('Zoom', 'prefix not first codepoint', dict(code=0, prefix_start=0, prefix_end=1, command_start=1, command_end=5)),
        ]
        for text, pattern, spec in faults:
            with patch.object(self.native, '_required_binding', return_value=self._reply_fault(**spec)):
                with self.assertRaisesRegex(RuntimeError, pattern):
                    self.native.parse_macro(text)
        self.assertEqual(self.native._native_alias_calls, before)

    def test_absent_stale_and_fault_injection_never_replay(self):
        with patch.dict(os.environ, {'NARWHAL_PURE_CORE': '/nonexistent/rust14-alias.so'}):
            with self.assertRaisesRegex(RuntimeError, 'unavailable'):
                self.native.parse_macro('Zoom')

        class StaleLib:
            narwhal_pure_core_abi_version = staticmethod(lambda: 1)
            narwhal_pure_core_alias_identity = staticmethod(lambda: 99)

        with patch.dict(os.environ, {'NARWHAL_PURE_CORE': '/stale/rust14-alias.so'}):
            with patch.object(self.native.ctypes, 'CDLL', return_value=StaleLib()):
                with self.assertRaisesRegex(RuntimeError, 'Stale'):
                    self.native.parse_macro('Zoom')

        with patch.object(self.native, '_required_binding', return_value=lambda *a: 99):
            with self.assertRaisesRegex(RuntimeError, 'Invalid Rust alias reply'):
                self.native.parse_macro('Zoom')

        with patch.object(self.native, '_required_binding', return_value=self._reply_fault(reserved=1, code=0)):
            with self.assertRaisesRegex(RuntimeError, 'Invalid Rust alias reply'):
                self.native.parse_macro('Zoom')

    def test_live_module_is_native_only(self):
        tree = ast.parse(Path(self.live.__file__).resolve().read_text(encoding='utf-8'))
        imported, assigned = set(), set()
        for node in ast.walk(tree):
            if isinstance(node, ast.Import):
                imported.update(a.name for a in node.names)
            elif isinstance(node, ast.ImportFrom):
                imported.add(node.module)
            elif isinstance(node, ast.Assign):
                for t in node.targets:
                    assigned.update(s.id for s in ast.walk(t) if isinstance(s, ast.Name))
            elif isinstance(node, ast.AnnAssign) and node.target is not None:
                assigned.update(s.id for s in ast.walk(node.target) if isinstance(s, ast.Name))
        self.assertNotIn('re', imported)
        self.assertNotIn('_MACRO_RE', assigned)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--library', type=Path, default=None)
    args = parser.parse_args()
    library = Path(args.library).resolve() if args.library else _default_library()
    if not library.is_file():
        raise RuntimeError('Required integrated alias library missing: %s' % library)
    os.environ['NARWHAL_PURE_CORE'] = str(library)
    suite = unittest.defaultTestLoader.loadTestsFromTestCase(AliasHostSmoke)
    result = unittest.TextTestRunner(verbosity=2).run(suite)
    return 0 if result.wasSuccessful() else 1


if __name__ == '__main__':
    raise SystemExit(main())
