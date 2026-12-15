"""Parity, FFI boundary, refusal, and Undo tests for Rust-backed Purge Groups.

Standalone tests verify ``narwhal3d.native_purge_groups`` and the C ABI export
``narwhal_pure_core_unused_groups_v1`` directly against the compiled
``narwhal_pure_core`` shared library (DLL/SO) with an independent oracle.
Host command tests (``NarwhalModel``, ``PurgeCmd``, Undo/Redo, and explicit
refusal of the remaining eight unbuilt Purge types) run when ``rhino3dm`` is
available in the active Python environment.
"""
from __future__ import annotations

import base64
import ctypes
import importlib.util
import os
from pathlib import Path
import random
import subprocess
import sys
import tempfile
import types
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
pkg = types.ModuleType("narwhal3d")
pkg.__path__ = [str(ROOT / "narwhal3d")]
pkg.__package__ = "narwhal3d"
sys.modules["narwhal3d"] = pkg

from narwhal3d import native_purge_groups  # noqa: E402

try:
    import rhino3dm as r3
    _HAVE_RHINO3DM = True
except ImportError:
    r3 = None
    _HAVE_RHINO3DM = False


def _oracle_unused(group_count, memberships):
    """Independent test-only specification oracle for unused group indices."""
    used = {m for m in memberships if 0 <= m < group_count}
    return tuple(i for i in range(group_count) if i not in used)


def _load_pkg_module(name, rel):
    full = f"narwhal3d.{name}"
    if full in sys.modules:
        return sys.modules[full]
    spec = importlib.util.spec_from_file_location(full, ROOT / rel)
    mod = importlib.util.module_from_spec(spec)
    sys.modules[full] = mod
    spec.loader.exec_module(mod)
    return mod


class PurgeGroupsNativeTests(unittest.TestCase):
    def setUp(self):
        native_purge_groups._reset_for_tests()

    def test_parity_with_oracle_across_empty_sparse_duplicate_and_out_of_range(self):
        cases = [
            (0, []),
            (0, [-1, 0, 1, 999]),
            (5, []),
            (4, [0, 1, 2, 3]),
            (4, [3, 2, 1, 0]),
            (6, [0, 2, 2, 5, 0]),
            (7, [5, -1, 2, 2, 5, 100, -(1 << 63), (1 << 63) - 1, -(1 << 70), (1 << 70), 0, 5]),
        ]
        rng = random.Random(20260607)
        for trial in range(25):
            count = rng.randint(0, 64)
            m_len = rng.randint(0, 128)
            memberships = [rng.randint(-8, count + 8) for _ in range(m_len)]
            cases.append((count, memberships))

        for group_count, memberships in cases:
            with self.subTest(group_count=group_count, n_memberships=len(memberships)):
                before = native_purge_groups._native_calls
                got = native_purge_groups.unused_group_indices(group_count, memberships)
                self.assertEqual(native_purge_groups._native_calls, before + 1)
                self.assertEqual(got, _oracle_unused(group_count, memberships))

    def test_large_sparse_table(self):
        count = 10_000
        memberships = [i for i in range(0, count, 4)] + [-10, count, count + 50, 0, 4]
        got = native_purge_groups.unused_group_indices(count, memberships)
        want = _oracle_unused(count, memberships)
        self.assertEqual(len(got), len(want))
        self.assertTrue(got == want, f"mismatch at prefix: got={got[:8]} want={want[:8]}")

    def test_direct_c_abi_short_buffer_and_error_contracts(self):
        native_purge_groups._binding()
        lib = native_purge_groups._cache[2]
        fn = lib.narwhal_pure_core_unused_groups_v1

        memberships = (ctypes.c_int64 * 3)(0, 2, 2)
        out_len = ctypes.c_size_t(0xDEAD)
        sentinel = native_purge_groups._SENTINEL_U32
        out_buf = (ctypes.c_uint32 * 4)(sentinel, sentinel, sentinel, sentinel)

        # Short buffer (capacity=1 < 2 needed) returns 1, updates out_len, leaves out_buf untouched.
        rc_short = fn(4, memberships, 3, out_buf, 1, ctypes.byref(out_len))
        self.assertEqual(rc_short, 1)
        self.assertEqual(out_len.value, 2)
        self.assertEqual(list(out_buf), [sentinel] * 4)

        # Zero capacity size query returns 1 with null output pointer.
        out_len.value = 0
        rc_query = fn(4, memberships, 3, None, 0, ctypes.byref(out_len))
        self.assertEqual(rc_query, 1)
        self.assertEqual(out_len.value, 2)

        # Null out_len returns -1 and leaves out_buf untouched.
        rc_null_len = fn(4, memberships, 3, out_buf, 4, None)
        self.assertEqual(rc_null_len, -1)
        self.assertEqual(list(out_buf), [sentinel] * 4)

        # Null memberships with non-zero length returns -1 and leaves out_len & out_buf untouched.
        out_len.value = 999
        rc_null_in = fn(4, None, 1, out_buf, 4, ctypes.byref(out_len))
        self.assertEqual(rc_null_in, -1)
        self.assertEqual(out_len.value, 999)
        self.assertEqual(list(out_buf), [sentinel] * 4)

        # Success writes exact ascending unused indices and leaves trailing slots untouched.
        rc_ok = fn(4, memberships, 3, out_buf, 4, ctypes.byref(out_len))
        self.assertEqual(rc_ok, 0)
        self.assertEqual(out_len.value, 2)
        self.assertEqual(list(out_buf), [1, 3, sentinel, sentinel])

    def test_input_validation_rejects_non_int_bool_and_out_of_bounds(self):
        for bad_count in (-1, True, False, "4", 1.5, native_purge_groups._MAX_GROUPS + 1):
            with self.assertRaises(ValueError):
                native_purge_groups.unused_group_indices(bad_count, [])
        for bad_member in (True, False, "1", 1.0, None):
            with self.assertRaises(TypeError):
                native_purge_groups.unused_group_indices(2, [bad_member])

        consumed = 0

        def bounded_stream(limit):
            nonlocal consumed
            for i in range(limit):
                consumed += 1
                yield i % 2

        with patch.object(native_purge_groups, "_MAX_MEMBERSHIPS", 4):
            self.assertEqual(native_purge_groups.unused_group_indices(3, bounded_stream(4)), (2,))
            consumed = 0
            with self.assertRaisesRegex(ValueError, "membership count out of bounds"):
                native_purge_groups.unused_group_indices(3, bounded_stream(100))
            self.assertEqual(consumed, 5)

    def test_missing_empty_stale_and_corrupted_native_refuse_without_fallback(self):
        with tempfile.TemporaryDirectory() as tmp:
            with patch.object(native_purge_groups, "_signature_from_env",
                              return_value=("env", str(Path(tmp) / "missing_lib"))):
                native_purge_groups._reset_for_tests()
                with self.assertRaises(native_purge_groups.NativePurgeGroupsError):
                    native_purge_groups.unused_group_indices(0, [])

        with patch.dict(os.environ, {"NARWHAL_PURE_CORE": ""}):
            native_purge_groups._reset_for_tests()
            with self.assertRaises(native_purge_groups.NativePurgeGroupsError):
                native_purge_groups.unused_group_indices(0, [])

        class BadVersion:
            narwhal_pure_core_abi_version = staticmethod(lambda: 999)

        with patch.object(native_purge_groups, "_cache", None), \
                patch.object(native_purge_groups.ctypes, "CDLL", return_value=BadVersion()):
            with self.assertRaises(native_purge_groups.NativePurgeGroupsError):
                native_purge_groups.unused_group_indices(2, [])

        with patch.object(native_purge_groups, "_cache", None), \
                patch.object(native_purge_groups.ctypes, "CDLL", return_value=object()):
            with self.assertRaises(native_purge_groups.NativePurgeGroupsError):
                native_purge_groups.unused_group_indices(2, [])

        def corrupt_on_error(group_count, in_ptr, in_len, out_ptr, out_cap, out_len_ptr):
            out_ptr[0] = 0
            return -1

        with patch.object(native_purge_groups, "_binding", return_value=corrupt_on_error):
            with self.assertRaisesRegex(
                native_purge_groups.NativePurgeGroupsError, "wrote output buffer"
            ):
                native_purge_groups.unused_group_indices(2, [])

        def corrupt_count(group_count, in_ptr, in_len, out_ptr, out_cap, out_len_ptr):
            ctypes.cast(out_len_ptr, ctypes.POINTER(ctypes.c_size_t))[0] = 99
            return 0

        with patch.object(native_purge_groups, "_binding", return_value=corrupt_count):
            with self.assertRaisesRegex(
                native_purge_groups.NativePurgeGroupsError, "out-of-range count"
            ):
                native_purge_groups.unused_group_indices(2, [])

    def test_linetype_table_validate_and_empty_constant_contracts(self):
        empty = native_purge_groups.EMPTY_LINETYPE_TABLE_V50
        native_purge_groups.linetype_table_validate(empty)
        self.assertEqual(native_purge_groups.linetype_table_ids(empty), ())
        self.assertEqual(native_purge_groups.linetype_table_names(empty), ())
        for bad in (b"", b"not a linetype table", empty[:-1], empty + b"\x00"):
            with self.assertRaises(ValueError):
                native_purge_groups.linetype_table_validate(bad)
        with self.assertRaises(ValueError):
            native_purge_groups.linetype_table_extract(b"not a 3dm archive")
        with self.assertRaises(ValueError):
            native_purge_groups.linetype_table_splice(b"not a 3dm archive", empty)

    @unittest.skipUnless(_HAVE_RHINO3DM, "rhino3dm unavailable")
    def test_linetype_table_wrapper_free_delete_splice_and_clean_child_exit(self):
        # Child process verifies exit code 0 (no rhino3dm Linetype wrapper shutdown segfault).
        script = "\n".join([
            "import base64, os, sys, tempfile, types",
            "import rhino3dm as r3",
            f"root = {str(ROOT)!r}",
            "pkg = types.ModuleType('narwhal3d')",
            "pkg.__path__ = [os.path.join(root, 'narwhal3d')]",
            "pkg.__package__ = 'narwhal3d'",
            "sys.modules['narwhal3d'] = pkg",
            "from narwhal3d import native_purge_groups as api",
            "f = r3.File3dm()",
            "for lt in (r3.Linetype.Dashed, r3.Linetype.Dots, r3.Linetype.Center, r3.Linetype.Border):",
            "    f.Linetypes.Add(lt)",
            "lay = r3.Layer(); lay.Name = 'Used'; lay.LinetypeIndex = 0; f.Layers.Add(lay)",
            "attr = r3.ObjectAttributes(); attr.Name = 'P1'; attr.LinetypeIndex = 2",
            "f.Objects.AddPoint(r3.Point3d(0, 0, 0), attr)",
            "raw0 = base64.b64decode(f.Encode())",
            "tab0 = api.linetype_table_extract(raw0)",
            "ids0 = api.linetype_table_ids(tab0)",
            "names0 = api.linetype_table_names(tab0)",
            "assert names0 == ('Dashed', 'Dots', 'Center', 'Border'), names0",
            "unused = api.unused_linetype_indices(len(f.Linetypes), [2, 0])",
            "assert unused == (1, 3), unused",
            "for i in unused:",
            "    f.Linetypes.Delete(ids0[i])",
            "fd, p = tempfile.mkstemp(suffix='.3dm')",
            "os.close(fd)",
            "try:",
            "    assert f.Write(p, 8)",
            "    f1 = r3.File3dm.Read(p)",
            "finally:",
            "    os.remove(p)",
            "raw1 = base64.b64decode(f1.Encode())",
            "tab1 = api.linetype_table_extract(raw1)",
            "names1 = api.linetype_table_names(tab1)",
            "assert names1 == ('Dashed', 'Center'), names1",
            "assert names1[int(f1.Objects[0].Attributes.LinetypeIndex)] == 'Center'",
            "assert names1[int(f1.Layers[0].LinetypeIndex)] == 'Dashed'",
            "restored_raw = api.linetype_table_splice(raw1, tab0)",
            "f2 = r3.File3dm.FromByteArray(restored_raw)",
            "tab2 = api.linetype_table_extract(base64.b64decode(f2.Encode()))",
            "assert api.linetype_table_names(tab2) == names0",
            "assert api.linetype_table_ids(tab2) == ids0",
        ])
        proc = subprocess.run([sys.executable, "-c", script], capture_output=True, text=True, check=False)
        self.assertEqual(proc.returncode, 0, f"child exited {proc.returncode}: {proc.stderr}")


@unittest.skipUnless(_HAVE_RHINO3DM, "rhino3dm unavailable")
class PurgeGroupsHostTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        for name, rel in (
            ("bridge", "narwhal3d/bridge.py"),
            ("model", "narwhal3d/model.py"),
            ("options", "narwhal3d/options.py"),
            ("commands", "narwhal3d/commands.py"),
        ):
            _load_pkg_module(name, rel)
        cls.bridge = sys.modules["narwhal3d.bridge"]
        cls.model = sys.modules["narwhal3d.model"]
        cls.commands = sys.modules["narwhal3d.commands"]
        cls.bridge.refresh_display_objects = lambda ctx, changes: True

    def _make_ctx(self):
        ctx = self.commands.NarwhalContext(self.model.NarwhalModel())
        ctx.selected_objects = lambda: []
        ctx.rebuild_display = lambda: None
        ctx.select_by_names = lambda names: None
        return ctx

    def _purge(self, ctx, option):
        cmd = type(self.commands.COMMANDS["purge"])()
        cmd.begin(ctx)
        return cmd.feed(option, ctx)

    def _group_names(self, ctx):
        return [ctx.model.file.Groups[i].Name for i in range(len(ctx.model.file.Groups))]

    def _memberships(self, ctx):
        names = self._group_names(ctx)
        return {
            o.Attributes.Name: sorted(names[i] for i in (o.Attributes.GetGroupList2() or [])
                                      if 0 <= i < len(names))
            for o in ctx.model.file.Objects
        }

    def test_purge_groups_undo_redo_noop_and_group_ungroup_flow(self):
        ctx = self._make_ctx()
        for name in ("Used1", "Empty", "Used2", "Spare"):
            g = r3.Group()
            g.Name = name
            ctx.model.file.Groups.Add(g)
        for name, x in (("P1", 0), ("P2", 1), ("P3", 2)):
            ctx.model.add_object(self.bridge.make_point((x, 0, 0)), name)
        for fobj in ctx.model.file.Objects:
            for gi in {"P1": (0, 2), "P2": (2,), "P3": ()}[fobj.Attributes.Name]:
                fobj.Attributes.AddToGroup(gi)

        before = self._memberships(ctx)
        depth = len(ctx.undo._undo)
        native_before = native_purge_groups._native_calls

        msg, done = self._purge(ctx, "Groups")
        self.assertTrue(done)
        self.assertEqual(msg, "Purged 2 unused group(s)")
        self.assertGreater(native_purge_groups._native_calls, native_before)
        self.assertEqual(self._group_names(ctx), ["Used1", "Used2"])
        self.assertEqual(self._memberships(ctx), before)
        self.assertEqual(len(ctx.undo._undo), depth + 1)

        ctx.undo_last()
        self.assertEqual(self._group_names(ctx), ["Used1", "Empty", "Used2", "Spare"])
        self.assertEqual(self._memberships(ctx), before)

        ctx.redo_last()
        self.assertEqual(self._group_names(ctx), ["Used1", "Used2"])
        self.assertEqual(self._memberships(ctx), before)

        depth = len(ctx.undo._undo)
        msg_noop, done_noop = self._purge(ctx, "Groups")
        self.assertTrue(done_noop)
        self.assertEqual(msg_noop, "Purge Groups: no unused groups to delete")
        self.assertEqual(len(ctx.undo._undo), depth)

    def test_production_extraction_stops_at_native_membership_admission_bound(self):
        # SDK extraction must be bounded before aggregate allocation, not only at FFI.
        seen = []
        class Attributes:
            def GetGroupList2(self):
                for index in range(20):
                    seen.append(index)
                    if len(seen) > 4:
                        raise AssertionError("production eagerly exhausted SDK memberships")
                    yield 0
        source = types.SimpleNamespace(file=types.SimpleNamespace(
            Groups=[None], Objects=[types.SimpleNamespace(Attributes=Attributes())]))
        with patch.object(native_purge_groups, "_MAX_MEMBERSHIPS", 3):
            with self.assertRaisesRegex(ValueError, "membership count out of bounds"):
                self.model.NarwhalModel.unused_group_ids(source)
        self.assertEqual(len(seen), 4)

    def test_missing_native_refuses_purge_groups_without_mutating_document(self):
        ctx = self._make_ctx()
        g = r3.Group()
        g.Name = "Empty"
        ctx.model.file.Groups.Add(g)
        depth = len(ctx.undo._undo)

        with tempfile.TemporaryDirectory() as tmp:
            with patch.object(native_purge_groups, "_signature_from_env",
                              return_value=("env", str(Path(tmp) / "missing_lib"))):
                native_purge_groups._reset_for_tests()
                with self.assertRaises(native_purge_groups.NativePurgeGroupsError):
                    self._purge(ctx, "Groups")

        native_purge_groups._reset_for_tests()
        self.assertEqual(self._group_names(ctx), ["Empty"])
        self.assertEqual(len(ctx.undo._undo), depth)

    def test_other_seven_unbuilt_options_remain_explicitly_refused(self):
        unbuilt = (
            "Annotation Styles",
            "Bitmaps",
            "Block Definitions",
            "Environments",
            "Hatch Patterns",
            "Textures",
        )
        for option in unbuilt:
            with self.subTest(option=option):
                ctx = self._make_ctx()
                g = r3.Group()
                g.Name = "Empty"
                ctx.model.file.Groups.Add(g)
                depth = len(ctx.undo._undo)
                msg, done = self._purge(ctx, option)
                self.assertTrue(done)
                self.assertIn(f"the {option} option is not implemented yet", msg)
                self.assertEqual(self._group_names(ctx), ["Empty"])
                self.assertEqual(len(ctx.undo._undo), depth)


if __name__ == "__main__":
    unittest.main(verbosity=2)
