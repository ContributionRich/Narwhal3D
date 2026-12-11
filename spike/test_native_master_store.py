"""The native master/recipe store is the AUTHORITY for exact masters, under one Undo.

application_core (`master_store.rs`) owns, per master key, the exact OCCT BinTools bytes,
their SHA256, the wrapper type and the recipe tree, AND which document object is bound to
which master handle (key, generation). There is no Python master registry: Python holds
handles and a decoded-shape cache keyed by the exact handle. Each Undo record carries a
native copy-on-write capture of entries and bindings, so Undo/Redo restores the exact master
even after the decoded cache AND the live native entry are gone.

Proven on a real producer -- box MINUS cylinder, 7 faces {PLANE:6, CYLINDER:1} -- through
boolean -> Undo -> Redo -> Undo -> save -> reload -> STEP.

Object bindings are populated by PRODUCTION paths only (`model.py` table hooks, snapshots,
native-edit projection, Undo/Redo restore; `narwhal_document.commit_masters` on reload):
`ProductionBindingTests` drives commands -- BooleanDifference, Rotate, Copy/Paste, Cut,
Undo, Redo -- and save -> a NEW process -> reload, and never calls a bind function itself.

Run: python3.13 <this> [--mutations]   (or under blender -b ... --python <this> -- --mutations)
"""
from pathlib import Path
import gc
import hashlib
import json
import subprocess
import uuid
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
from narwhal3d import bridge, kernel, narwhal_document as doc  # noqa: E402
from narwhal3d import commands, library_geometry, state  # noqa: E402
from narwhal3d import model as model_module  # noqa: E402
from narwhal3d.kernel import occt_backend as ob  # noqa: E402
from narwhal3d.model import NarwhalModel  # noqa: E402


def published(model=None):
    """`model` as THE application document (`AppState.set_model`), the only model whose
    objects own process-wide bindings."""
    model = model or NarwhalModel()
    state.app_state.set_model(model)
    return model


def summary(shape):
    return (round(ob.volume(shape), 9), dict(ob.face_types(shape)), ob.is_airtight(shape))


def x_range(shape):
    from OCP.BRepBndLib import BRepBndLib
    from OCP.Bnd import Bnd_Box
    box = Bnd_Box()
    BRepBndLib.Add_s(shape, box)
    return box.CornerMin().X(), box.CornerMax().X()


def drilled_box():
    box = bridge.make_box((0, 0, 0), (10, 10, 0), 10)
    return bridge.boolean_brep(box, bridge.make_cylinder((3, 5, -1), 1, 12), 'DIFFERENCE')


class NativeMasterStoreTests(unittest.TestCase):
    def setUp(self):
        self.geometry = drilled_box()
        self.key = kernel.master_key_of(self.geometry)
        self.master = kernel.master_of(self.geometry)
        self.expected = summary(self.master)

    def test_register_publishes_exact_bytes_and_recipe_natively(self):
        self.assertEqual(self.expected[1], {'PLANE': 6, 'CYLINDER': 1})
        self.assertTrue(self.expected[2])
        entry = kernel.master_store_entry(self.geometry)
        self.assertEqual(entry['key'], self.key)
        self.assertEqual(entry['sha256'],
                         hashlib.sha256(bytes(ob.shape_to_bytes(self.master))).hexdigest())
        self.assertEqual(entry['recipe'], kernel.recipe_of(self.geometry))
        self.assertEqual(entry['recipe']['kind'], 'boolean')

    def test_python_registry_is_deleted(self):
        for name in ('_MASTERS', '_MASTER_GEN'):
            self.assertFalse(hasattr(kernel, name), f'kernel.{name} must not exist')
        generation = kernel.master_store().info(self.key)[0]
        self.assertTrue(generation)
        self.assertTrue(all(isinstance(k, tuple) and len(k) == 2 for k in kernel._DECODED),
                        'the decode cache is keyed by exact handle (key, generation)')
        self.assertIs(kernel._DECODED[(self.key, generation)], self.master)

    def test_native_store_not_python_cache_is_the_authority(self):
        generation = kernel.master_store().info(self.key)[0]
        # A cache miss decodes the exact native bytes ...
        kernel._DECODED.pop((self.key, generation))
        decoded = kernel.master_of(self.geometry)
        self.assertIsNot(decoded, self.master)
        self.assertEqual(summary(decoded), self.expected)
        # ... and a cached shape the store no longer holds is NOT a master.
        kernel.master_store().drop(self.key)
        self.assertIn((self.key, generation), kernel._DECODED)
        self.assertIsNone(kernel.master_of(self.geometry))
        self.assertIn('NO master is registered', kernel.honesty_problem(self.geometry) or '')

    def test_opaque_test_values_are_native_handles_never_exact(self):
        proxy = bridge.make_box((0, 0, 0), (1, 1, 0), 1)
        sentinel = object()
        key = kernel.register_master(proxy, sentinel)
        self.assertIs(kernel.master_of(proxy), sentinel)
        self.assertFalse(kernel.master_store_entry(proxy)['exact'])
        # The value lives only under its native handle: once the store drops the
        # handle, nothing answers for it, and a reinstated entry cannot be decoded.
        snapshot = kernel.master_store_snapshot()
        kernel._evict(key)
        self.assertIsNone(kernel.master_of(proxy))
        snapshot.restore([key])
        self.assertIsNone(kernel.master_of(proxy), 'an opaque value is never decoded')

    def test_object_identity_add_copy_delete_undo_redo(self):
        model = published()
        empty = model.snapshot()
        oid, _ = model.add_object(self.geometry, 'Drilled', 0)             # add hook
        self.assertEqual(kernel.object_master_handle(oid),
                         (self.key, kernel.master_store().info(self.key)[0]))
        # A copy (Duplicate keeps the user strings) binds the same immutable handle ...
        copy_id, _ = model.add_object(self.geometry.Duplicate(), 'Copy', 0)
        self.assertEqual(kernel.object_master_handle(copy_id)[0], self.key)
        added = model.snapshot()
        # ... and stays independent: moving the copy rebinds ONLY the copy.
        moved = bridge.transform_geometry(model.file.Objects.FindId(copy_id).Geometry,
                                          bridge.r3.Transform.Translation(50, 0, 0))
        self.assertTrue(model.replace_geometry(copy_id, moved))        # replace hook
        self.assertNotEqual(kernel.object_master_handle(copy_id)[0], self.key)
        original = kernel.object_master(oid)
        self.assertEqual(summary(original), self.expected)
        self.assertLess(x_range(original)[1], 11, 'the source did not move')
        self.assertGreater(x_range(kernel.object_master(copy_id))[0], 49)
        # A key a live object is bound to is never collected from under it.
        self.assertFalse(kernel.master_store().drop(self.key))
        self.assertIs(kernel.object_master(oid), original)
        # Delete both: unbound at once, and the original's master collected everywhere.
        for item in (oid, copy_id):
            self.assertTrue(model.remove_object(item))                  # delete hook
            self.assertIsNone(kernel.object_master_handle(item))
        deleted = model.snapshot()
        kernel._evict(self.key)
        self.assertEqual(kernel.master_store().info(self.key)[0], 0)
        self.assertIsNone(kernel.object_master(oid))

        model.restore(added)                                               # Undo
        self.assertEqual(kernel.object_master_handle(oid)[0], self.key)
        self.assertEqual(kernel.object_master_handle(copy_id)[0], self.key)
        self.assertEqual(summary(kernel.object_master(copy_id)), self.expected)
        model.restore(deleted)                                             # Redo
        self.assertIsNone(kernel.object_master_handle(oid))
        model.restore(added)
        model.restore(empty)                                               # Undo past add
        self.assertIsNone(kernel.object_master_handle(oid))
        self.assertIsNone(kernel.object_master_handle(copy_id))

    def test_object_identity_survives_save_reload(self):
        model = published()
        oid, _ = model.add_object(self.geometry, 'Drilled', 0)
        with tempfile.TemporaryDirectory() as folder:
            target = Path(folder) / 'bound.narwhal'
            self.assertTrue(doc.save_model(model, target))
            kernel.forget_masters()                     # a new process: nothing survives
            self.assertEqual(kernel.master_store().stats()['objects'], 0)
            reopened = doc.load_model(target)
            doc.commit_model(state.app_state, reopened, str(target))   # reload hook
            self.assertEqual(summary(kernel.object_master(oid)), self.expected)
            self.assertIsNone(kernel.object_master(uuid.uuid4()))

    def test_undo_redo_save_reload_step_restores_from_native_records(self):
        # NOT the published document: it owns no object bindings, so its Undo/Redo
        # rests on the record's native entry capture alone.
        model = NarwhalModel()
        model.snapshot()
        oid, _ = model.add_object(self.geometry, 'Drilled', 0)
        with_boolean = model.snapshot()
        self.assertTrue(model.remove_object(oid))
        deleted = model.snapshot()
        # The collector reclaims the master everywhere: cache and live native entry.
        kernel._evict(self.key)
        self.assertFalse(any(k == self.key for k, _ in kernel._DECODED))
        self.assertEqual(kernel.master_store().info(self.key)[0], 0)

        model.restore(with_boolean)                                   # Undo
        proxy = model.file.Objects.FindId(oid).Geometry
        restored = kernel.master_of(proxy)
        self.assertIsNotNone(restored, 'Undo lost the exact master')
        self.assertEqual(summary(restored), self.expected)
        self.assertIsNone(kernel.honesty_problem(proxy))
        model.restore(deleted)                                        # Redo
        self.assertIsNone(model.file.Objects.FindId(oid))
        kernel._evict(self.key)
        model.restore(with_boolean)                                   # Undo again
        proxy = model.file.Objects.FindId(oid).Geometry
        self.assertEqual(summary(kernel.master_of(proxy)), self.expected)

        with tempfile.TemporaryDirectory() as folder:
            target = Path(folder) / 'drilled.narwhal'
            self.assertTrue(doc.save_model(model, target))
            kernel.forget_masters()                     # a new process: nothing survives
            self.assertEqual(kernel.master_store().stats()['entries'], 0)
            reopened = doc.load_model(target)
            doc.commit_masters(reopened)
            item = reopened.file.Objects.FindId(oid).Geometry
            master = kernel.master_of(item)
            self.assertEqual(summary(master), self.expected)
            self.assertIsNotNone(kernel.master_store_entry(item))
            step = Path(folder) / 'drilled.step'
            ob.export_step(master, str(step))
            self.assertIn('CYLINDRICAL_SURFACE', step.read_text(errors='replace'))


class _Shown:
    def __init__(self, name):
        self.name = name


class HeadlessContext(commands.NarwhalContext):
    """The production command context (its Undo/Redo, note_change and publication
    paths) with only the Blender display and the clipboard replaced."""

    def __init__(self, model):
        super().__init__(model)
        self.selection, self.clipboard, self.made = [], None, 0

    def selected_objects(self):
        return [_Shown(name) for name in self.selection]

    def select_by_names(self, names, already_expanded=False):
        self.selection = list(names)
        return list(names)

    def object_by_name(self, name):
        return None

    def rebuild_display(self):
        return 0

    def active_cplane(self):
        return None

    def add_geometry(self, geom, base_name, layer_index=None, *, publication_check=None,
                     attributes=None):
        self.made += 1
        name = f'{base_name}_{self.made}'
        oid, _ = self.model.add_object(geom, name, int(layer_index or 0),
                                       attributes=attributes)
        return oid, name

    def set_clipboard_text(self, text):
        self.clipboard = text

    def get_clipboard_text(self):
        return self.clipboard


def run_command(ctx, key, lines=()):
    command = type(commands.COMMANDS[key])()
    reply = command.begin(ctx)
    for line in lines:
        reply = command.feed(line, ctx)
    return reply


class ProductionBindingTests(unittest.TestCase):
    """Every binding comes from a production path; these tests only LOOK."""

    def ids(self, model):
        return {(o.Attributes.Name or ''): str(o.Attributes.Id) for o in model.file.Objects}

    def assert_exact(self, model, seen, step):
        """Each object is bound to exactly the live master its geometry names (or to
        nothing when it names none); an id no longer in the document is unbound."""
        store = kernel.master_store()
        present = set()
        for fobj in model.file.Objects:
            oid, geom = str(fobj.Attributes.Id), fobj.Geometry
            present.add(oid)
            key = kernel.master_key_of(geom)
            generation = store.info(key)[0] if key else 0
            expected = (key, generation) if generation else None
            self.assertEqual(kernel.object_master_handle(oid), expected,
                             f'{step}: {fobj.Attributes.Name} bound to the wrong handle')
            if expected is not None:
                self.assertIs(kernel.object_master(oid), kernel.master_of(geom), step)
        for oid in set(seen) - present:
            self.assertIsNone(kernel.object_master_handle(oid), f'{step}: {oid} still bound')
        seen.update(present)

    def test_commands_undo_redo_bind_exactly(self):
        model = published()
        ctx = HeadlessContext(model)
        seen = set()
        model.add_object(bridge.make_box((0, 0, 0), (10, 10, 0), 10), 'target', 0)
        model.add_object(bridge.make_cylinder((3, 5, -1), 1, 12), 'cutter', 0)
        boolean = commands.BooleanDifferenceCmd()
        boolean.args = [['target'], ['cutter']]
        message, _ = boolean._recorded(ctx, lambda: boolean.execute(ctx))
        self.assertIn('Created Boolean_', message)
        names = self.ids(model)
        result_name = next(n for n in names if n.startswith('Boolean_'))
        result = names[result_name]
        self.assertIsNotNone(kernel.object_master_handle(result), 'boolean add hook')
        self.assertEqual(summary(kernel.object_master(result))[1],
                         {'PLANE': 6, 'CYLINDER': 1})
        self.assert_exact(model, seen, 'BooleanDifference')

        # Rotate edits the document geometry IN PLACE (a fresh master key); the next
        # record boundary -- Paste's snapshot -- rebinds it before capturing.
        ctx.selection = [result_name]
        before = kernel.object_master_handle(result)
        run_command(ctx, 'rotate', ['0,0,0', '90'])
        self.assertNotEqual(
            kernel.master_key_of(model.file.Objects.FindId(result).Geometry), before[0])
        commands.CopyToClipboardCmd().execute(ctx)
        paste = commands.PasteCmd()
        paste.execute(ctx)
        pasted = self.ids(model)[paste.pasted_names[0]]
        self.assertNotEqual(kernel.object_master_handle(pasted)[0],
                            kernel.object_master_handle(result)[0],
                            'a pasted solid owns its own rehydrated master')
        self.assertEqual(summary(kernel.object_master(pasted)),
                         summary(kernel.object_master(result)))
        self.assert_exact(model, seen, 'Rotate + Paste')

        # Cut removes the pasted copy at once (delete hook); the source keeps its master.
        ctx.selection = list(paste.pasted_names)
        commands.CutCmd().execute(ctx)
        self.assertIsNone(kernel.object_master_handle(pasted), 'cut delete hook')
        self.assert_exact(model, seen, 'Cut')

        self.assertEqual(ctx.undo.undo_names()[:4],
                         ['Cut', 'Paste', 'Rotate', 'BooleanDifference'])
        for step in ('Cut', 'Paste', 'Rotate', 'BooleanDifference'):
            self.assertEqual(ctx.undo_last(), step)
            self.assert_exact(model, seen, f'Undo {step}')
        self.assertIsNone(kernel.object_master_handle(result))
        for step in ('BooleanDifference', 'Rotate', 'Paste', 'Cut'):
            self.assertEqual(ctx.redo_last(), step)
            self.assert_exact(model, seen, f'Redo {step}')
        self.assertIsNotNone(kernel.object_master_handle(result))

    def test_history_owns_exact_master_captures_box_cylinder_move(self):
        """A1 slice: application_core HISTORY owns each record's exact master capture.

        Box + cylinder creation, then Move (fresh exact masters), then Undo/Redo: every
        record payload's capture is owned by the native history (`payload_masters`), the
        Python release is detached, and each object returns to the byte-identical exact
        master (SHA256 of the OCCT bytes) it had in that state. Clearing the history
        releases the captures natively.
        """
        model = published()
        ctx = HeadlessContext(model)
        store = kernel.master_store()

        def exact():
            out = {}
            for fobj in model.file.Objects:
                entry = kernel.master_store_entry(fobj.Geometry)
                if entry is None:
                    continue
                out[fobj.Attributes.Name] = (entry['sha256'],
                                             summary(kernel.master_of(fobj.Geometry)))
            return out

        def owned_by_history():
            stack = ctx.undo._backend
            values = [v for v in stack._arena.values() if getattr(v, 'masters', None)]
            self.assertTrue(values, 'no record carries a master capture')
            for value in values:
                handle = stack.payload_masters(value)
                self.assertEqual(handle, value.masters.handle,
                                 'the history does not own this record\'s capture')
                self.assertFalse(value.masters._finalizer.alive,
                                 'Python still releases a history-owned capture')

        # box + cylinder creation, then BooleanDifference (the master-backed producer:
        # 7 faces {PLANE:6, CYLINDER:1}), then Move -- each one Undo record.
        model.add_object(bridge.make_box((0, 0, 0), (10, 10, 0), 10), 'target', 0)
        model.add_object(bridge.make_cylinder((3, 5, -1), 1, 12), 'cutter', 0)
        boolean = commands.BooleanDifferenceCmd()
        boolean.args = [['target'], ['cutter']]
        boolean._recorded(ctx, lambda: boolean.execute(ctx))
        name = next(n for n in self.ids(model) if n.startswith('Boolean_'))
        created = exact()
        self.assertEqual(created[name][1][1], {'PLANE': 6, 'CYLINDER': 1})
        self.assertTrue(created[name][1][2], 'not airtight')
        ctx.selection = [name]
        run_command(ctx, 'move', ['0,0,0', '25,0,0'])
        moved = exact()
        self.assertNotEqual(moved[name][0], created[name][0], 'the solid did not move')
        self.assertEqual(moved[name][1], created[name][1], 'Move changed the shape')
        before = store.stats()['snapshots']
        self.assertEqual(ctx.undo_last(), 'Move')
        owned_by_history()
        self.assertEqual(exact(), created, 'Undo did not restore the exact masters')
        self.assertEqual(ctx.redo_last(), 'Move')
        self.assertEqual(exact(), moved, 'Redo did not restore the exact masters')
        self.assertEqual(ctx.undo_last(), 'Move')
        self.assertEqual(exact(), created)
        owned_by_history()
        self.assertGreaterEqual(store.stats()['snapshots'], before)
        ctx.undo.clear()
        gc.collect()
        self.assertLess(store.stats()['snapshots'], before,
                        'retired history payloads did not release their captures')

    def _sha_chain(self):
        """Box + cylinder -> BooleanDifference -> Move -> FilletEdge, then Undo x3 and
        Redo x3. Returns, per visited state, the sorted SHA256 of every object's exact
        master bytes with its (volume, face types, airtight)."""
        from narwhal3d.native_history import NativeUndoStack
        model = published()
        ctx = HeadlessContext(model)

        def state_of():
            out = []
            for fobj in model.file.Objects:
                entry = kernel.master_store_entry(fobj.Geometry)
                if entry is not None:
                    out.append((entry['sha256'], repr(summary(kernel.master_of(fobj.Geometry)))))
            return tuple(sorted(out))

        model.add_object(bridge.make_box((0, 0, 0), (10, 10, 0), 10), 'target', 0)
        model.add_object(bridge.make_cylinder((3, 5, -1), 1, 12), 'cutter', 0)
        states = [state_of()]
        boolean = commands.BooleanDifferenceCmd()
        boolean.args = [['target'], ['cutter']]
        boolean._recorded(ctx, lambda: boolean.execute(ctx))
        name = next(n for n in self.ids(model) if n.startswith('Boolean_'))
        states.append(state_of())
        ctx.selection = [name]
        run_command(ctx, 'move', ['0,0,0', '25,0,0'])
        states.append(state_of())
        oid = self.ids(model)[name]
        fillet = type(commands.COMMANDS['filletedge'])()

        def apply_fillet():
            geom = model.file.Objects.FindId(oid).Geometry
            filleted = bridge.bevel_edges_occt(geom, 0.5, edge_indices=[1])
            self.assertIsNotNone(filleted, bridge.last_occt_decline())
            ctx.note_change(fillet.name)
            model.replace_geometry(oid, filleted)
        fillet._recorded(ctx, apply_fillet)
        states.append(state_of())
        filleted = summary(kernel.object_master(oid))
        self.assertIn('CYLINDER', filleted[1])
        self.assertTrue(filleted[2], 'fillet not airtight')
        self.assertEqual(len(set(states)), 4, 'every step must change the exact masters')
        visited = []
        for _ in range(3):
            ctx.undo_last()
            visited.append(state_of())
        for _ in range(3):
            ctx.redo_last()
            visited.append(state_of())
        self.assertEqual(visited, states[2::-1] + states[1:],
                         'Undo/Redo did not return each state\'s exact masters')
        self.assertIsInstance(ctx.undo._backend, NativeUndoStack)
        return states + visited

    def test_history_drives_restore_byte_identical_to_python_path(self):
        """A1 step 1: Undo/Redo restore is driven by the history (`restore_masters`, by
        payload, binary lists) and yields byte-identical masters, state for state, to
        the host-handle restore it replaces."""
        from narwhal3d.native_history import NativeUndoStack
        calls = []
        native = NativeUndoStack.restore_masters

        def counted(stack, payload, keys, objects):
            calls.append((len(keys), len(objects)))
            return native(stack, payload, keys, objects)
        NativeUndoStack.restore_masters = counted
        try:
            routed = self._sha_chain()
        finally:
            NativeUndoStack.restore_masters = native
        self.assertTrue(any(k for k, _ in calls) and any(o for _, o in calls),
                        f'Undo/Redo did not restore keys and objects natively: {calls}')
        # The pre-step-1 route: the same history-owned capture, restored by handle.
        adopt = kernel.MasterStoreSnapshot.adopt_into_history
        kernel.MasterStoreSnapshot.adopt_into_history = (
            lambda snap, attach, restore: adopt(snap, attach, None))
        try:
            calls.clear()
            legacy = self._sha_chain()
        finally:
            kernel.MasterStoreSnapshot.adopt_into_history = adopt
        self.assertEqual(calls, [])
        self.assertEqual(routed, legacy, 'native restore differs from the Python path')

    def _rollback_chain(self):
        """Box + cylinder -> BooleanDifference -> FilletEdge -> Move, then a command that
        replaces the solid, deletes the live exact master and FAILS: its rollback must
        return every exact master to the pre-command state. Returns the SHA256 state
        per step (and after the rollback)."""
        model = published()
        ctx = HeadlessContext(model)

        def state_of():
            out = []
            for fobj in model.file.Objects:
                entry = kernel.master_store_entry(fobj.Geometry)
                if entry is None:
                    self.assertIsNone(kernel.master_key_of(fobj.Geometry),
                                      f'{fobj.Attributes.Name} lost its exact master')
                    continue
                out.append((fobj.Attributes.Name, entry['sha256'],
                            repr(summary(kernel.master_of(fobj.Geometry)))))
            return tuple(sorted(out))

        model.add_object(bridge.make_box((0, 0, 0), (10, 10, 0), 10), 'target', 0)
        model.add_object(bridge.make_cylinder((3, 5, -1), 1, 12), 'cutter', 0)
        states = [state_of()]
        boolean = commands.BooleanDifferenceCmd()
        boolean.args = [['target'], ['cutter']]
        boolean._recorded(ctx, lambda: boolean.execute(ctx))
        name = next(n for n in self.ids(model) if n.startswith('Boolean_'))
        oid = self.ids(model)[name]
        states.append(state_of())
        fillet = type(commands.COMMANDS['filletedge'])()

        def apply_fillet():
            filleted = bridge.bevel_edges_occt(model.file.Objects.FindId(oid).Geometry,
                                               0.5, edge_indices=[1])
            self.assertIsNotNone(filleted, bridge.last_occt_decline())
            ctx.note_change(fillet.name)
            model.replace_geometry(oid, filleted)
        fillet._recorded(ctx, apply_fillet)
        states.append(state_of())
        self.assertIn('CYLINDER', summary(kernel.object_master(oid))[1])
        ctx.selection = [name]
        run_command(ctx, 'move', ['0,0,0', '25,0,0'])
        states.append(state_of())
        self.assertEqual(len(set(states)), 4, 'every step must change the exact masters')
        store = kernel.master_store()
        open_before = store.open_rollbacks()
        taken = []
        scope = model.rollback_scope

        def recorded_scope():
            rollback = scope()
            taken.extend([rollback.token] if rollback is not None else [])
            return rollback
        model.rollback_scope = recorded_scope
        moved_key = kernel.master_key_of(model.file.Objects.FindId(oid).Geometry)

        def failing_paste(ctx_, fragment, rehydrate):
            # The command changes the exact masters, then fails part-way.
            model.replace_geometry(oid, bridge.make_box((0, 0, 0), (1, 1, 0), 1))
            self.assertTrue(store.drop(moved_key), 'the live moved master was not dropped')
            self.assertEqual(store.open_rollbacks(), open_before + len(taken))
            raise RuntimeError('forced failure')
        real = commands._paste_document_fragment
        commands._paste_document_fragment = failing_paste
        try:
            with self.assertRaisesRegex(RuntimeError, 'forced failure'):
                commands._apply_document_fragment(ctx, None)
        finally:
            commands._paste_document_fragment = real
        states.append(state_of())
        self.assertEqual(states[-1], states[-2], 'rollback did not restore the exact masters')
        self.assertEqual(kernel.object_master_handle(oid)[0], moved_key)
        self.assertEqual(store.open_rollbacks(), open_before, 'the rollback scope stayed open')
        for token in taken:
            with self.assertRaisesRegex(kernel.KernelError, 'absent'):
                store.snapshots_equal(token, token)   # Rust freed the rollback capture
        return states

    def test_failed_command_rolls_back_through_native_token(self):
        """A1 step 3: a failed command rolls the exact masters back through its native
        rollback scope (never the snapshot's own capture), byte-identical per state to
        the snapshot-capture route it replaces, and Rust frees the scope."""
        calls = []
        native = kernel.MasterRollback.restore_objects

        def counted(token, objects):
            calls.append(token.token)
            return native(token, objects)
        snapshot_restore = kernel.MasterStoreSnapshot.restore

        def refuse(*_a, **_k):
            raise AssertionError('a rollback used the snapshot capture')
        kernel.MasterRollback.restore_objects = counted
        try:
            routed = self._rollback_chain()
            self.assertTrue(calls, 'the rollback did not use its native token')
            # During a rollback no snapshot capture may be restored.
            kernel.MasterStoreSnapshot.restore = refuse
            try:
                self._rollback_chain()
            finally:
                kernel.MasterStoreSnapshot.restore = snapshot_restore
        finally:
            kernel.MasterRollback.restore_objects = native
        # The pre-step-3 route: the baseline snapshot's own capture.
        scope = model_module.NarwhalModel.rollback_scope
        model_module.NarwhalModel.rollback_scope = lambda self: None
        try:
            legacy = self._rollback_chain()
        finally:
            model_module.NarwhalModel.rollback_scope = scope
        self.assertEqual(routed, legacy, 'the native rollback differs from the snapshot path')
        gc.collect()   # release the three chains' Undo captures before the next test counts

    def test_rollback_token_is_freed_natively_and_refuses_by_name(self):
        store = kernel.master_store()
        open_before = store.open_rollbacks()
        outer = kernel.master_rollback()
        inner = kernel.master_rollback()       # never released by the host
        self.assertEqual(store.open_rollbacks(), open_before + 2)
        self.assertFalse(store.release(outer.token), 'a history release freed a rollback scope')
        self.assertEqual(store._release_v1(outer.token), 13)   # rollback scope, by name
        outer.release()
        self.assertEqual(store.open_rollbacks(), open_before, 'Rust freed the nested scope')
        with self.assertRaisesRegex(kernel.KernelError, 'absent'):
            store.rollback_restore(inner.token, whole=True)
        inner.release()                        # already freed with its enclosing scope
        # Named keys come back exactly even for a master no object is bound to.
        proxy = drilled_box()
        key = kernel.master_key_of(proxy)
        entry = kernel.master_store_entry(proxy)
        with kernel.master_rollback() as scope:
            self.assertTrue(store.drop(key))
            self.assertIsNone(kernel.master_store_entry(proxy))
            self.assertEqual(scope.restore([key]), 1)
        self.assertEqual(kernel.master_store_entry(proxy), entry)
        self.assertEqual(store.open_rollbacks(), open_before)

    def test_history_restore_refuses_by_name(self):
        """A retired payload's capture cannot be restored: the history refuses by name."""
        from narwhal3d.native_history import HistoryError
        model = published()
        ctx = HeadlessContext(model)
        model.add_object(bridge.make_box((0, 0, 0), (10, 10, 0), 10), 'target', 0)
        ctx.selection = ['target']
        run_command(ctx, 'move', ['0,0,0', '5,0,0'])
        stack = ctx.undo._backend
        value = next(v for v in stack._arena.values() if getattr(v, 'masters', None))
        snap = value.masters
        ctx.undo.clear()
        gc.collect()
        with self.assertRaises(HistoryError) as caught:
            snap.restore_objects([self.ids(model)['target']])
        self.assertIn(caught.exception.code, ('invalid_payload',))
        with self.assertRaises(kernel.KernelError):
            snap.restore(None)

    def test_native_adapter_edits_release_bindings(self):
        """The #234 adapter deletes through rhino3dm's ORIGINAL callables (no table hook),
        marks the registry natively, then projects the ids (`note_native_edit`)."""
        model = published()
        first, _ = model.add_object(drilled_box(), 'first', 0)
        second, _ = model.add_object(drilled_box(), 'second', 0)
        model.snapshot()
        delete = model_module.SDK_ORIGINALS['delete']
        delete(model.file.Objects, first)
        model._object_registry.mark([first], moved=True)
        model_module.note_native_edit([first], moved=True)
        self.assertIsNone(kernel.object_master_handle(first), 'native edit projection')
        # Unknown extent: reconciled at the next snapshot, before it captures bindings.
        delete(model.file.Objects, second)
        model._object_registry.mark([second], moved=True)
        model_module.note_native_edit(None, moved=True)
        self.assertIsNotNone(kernel.object_master_handle(second))
        model.snapshot()
        self.assertIsNone(kernel.object_master_handle(second), 'snapshot reconciliation')

    def test_candidate_models_never_rebind_the_document(self):
        model = published()
        oid, _ = model.add_object(drilled_box(), 'part', 0)
        handle = kernel.object_master_handle(oid)
        self.assertIsNotNone(handle)
        # A library candidate is the document re-decoded: the SAME UUIDs with fresh
        # masters, and rows it then deletes. None of it may touch the document's bindings.
        candidate = library_geometry._clone_subset(model)
        copied = candidate.file.Objects.FindId(oid)
        self.assertIsNotNone(copied)
        self.assertNotEqual(kernel.master_key_of(copied.Geometry), handle[0])
        self.assertTrue(candidate.remove_object(oid))
        candidate.snapshot()
        self.assertEqual(kernel.object_master_handle(oid), handle)

    def test_document_switch_releases_previous_bindings(self):
        old = published()
        oid, _ = old.add_object(drilled_box(), 'old', 0)
        self.assertIsNotNone(kernel.object_master_handle(oid))
        new = published()                                              # File > New
        fresh, _ = new.add_object(drilled_box(), 'new', 0)
        self.assertIsNotNone(kernel.object_master_handle(fresh))
        self.assertIsNone(kernel.object_master_handle(oid), 'a closed document stays bound')

    def test_published_document_binds_without_an_edit(self):
        # Built while another model is the document, so nothing bound it yet (a reopened
        # or imported model); publishing it alone must bind -- no edit, no snapshot.
        model = NarwhalModel()
        oid, _ = model.add_object(drilled_box(), 'opened', 0)
        self.assertIsNone(kernel.object_master(oid), 'a candidate model wrote bindings')
        published(model)
        master = kernel.object_master(oid)
        self.assertIsNotNone(master, 'set_model left the published document unbound')
        self.assertEqual(summary(master)[1], {'PLANE': 6, 'CYLINDER': 1})

    def test_closed_document_releases_its_bindings(self):
        model = published()
        oid, _ = model.add_object(drilled_box(), 'part', 0)
        self.assertIsNotNone(kernel.object_master_handle(oid))
        # `set_model` (File > New) now claims the bindings at once, which releases these
        # before any collection (test_published_document_binds_without_an_edit). The owner's
        # GC release covers an owner dropped with NO successor claim, so drop it that way.
        successor = NarwhalModel()
        state.app_state.model, state.app_state.ctx = successor, commands.NarwhalContext(successor)
        try:
            del model
            gc.collect()
            self.assertIsNone(kernel.object_master_handle(oid), 'a dead document pins masters')
        finally:
            published()

    def test_bound_master_is_collected_once_unbound(self):
        if kernel.master_lifetime() is None:
            self.skipTest('native master lifetime is not qualified on this host')
        model = published()
        geom = drilled_box()
        key = kernel.master_key_of(geom)
        oid, _ = model.add_object(geom, 'part', 0)
        del geom
        # An unreconciled delete: the store refuses to drop the still-bound key ...
        model_module.SDK_ORIGINALS['delete'](model.file.Objects, oid)
        model._object_registry.mark([oid], moved=True)
        gc.collect()
        kernel.collect_masters()
        self.assertTrue(kernel.master_held(key), 'a bound master was dropped')
        # ... and collects it once the next snapshot releases the binding.
        model.snapshot()
        gc.collect()
        kernel.collect_masters()
        self.assertFalse(kernel.master_held(key), 'an unbound released master leaked')

    def test_save_new_process_reload_binds_every_object(self):
        model = published()
        oid, _ = model.add_object(drilled_box(), 'part', 0)
        plain, _ = model.add_object(bridge.make_box((20, 0, 0), (1, 1, 0), 1), 'plain', 0)
        expected = {oid: list(summary(kernel.object_master(oid))), plain: None}
        with tempfile.TemporaryDirectory() as folder:
            target = Path(folder) / 'bound.narwhal'
            self.assertTrue(doc.save_model(model, target))
            (Path(folder) / 'expected.json').write_text(json.dumps(expected))
            result = subprocess.run(_rerun_command() + _child_args('--reload-child', folder),
                                    capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stdout[-3000:] + result.stderr[-3000:])
        self.assertIn('RELOAD-CHILD OK', result.stdout)


def reload_child(folder):
    """A NEW process: open the saved document through the production publication."""
    folder = Path(folder)
    source = folder / 'bound.narwhal'
    expected = json.loads((folder / 'expected.json').read_text())
    model = doc.load_model(source)
    doc.commit_model(state.app_state, model, str(source))
    failures = []
    for oid, want in expected.items():
        fobj = model.file.Objects.FindId(oid)
        handle = kernel.object_master_handle(oid)
        if want is None:
            if handle is not None:
                failures.append(f'{oid} names no master but is bound to {handle}')
            continue
        key = kernel.master_key_of(fobj.Geometry)
        if handle is None or handle[0] != key:
            failures.append(f'{oid} bound to {handle}; its geometry names {key}')
            continue
        got = list(summary(kernel.object_master(oid)))
        if got != want:
            failures.append(f'{oid} master {got} != saved {want}')
    # A library candidate of the same file (same UUIDs) must not take the bindings.
    handles = {oid: kernel.object_master_handle(oid) for oid in expected}
    candidate = doc.load_model(source)
    doc.commit_masters(candidate)
    if {oid: kernel.object_master_handle(oid) for oid in expected} != handles:
        failures.append('a candidate load rebound the document objects')
    print('\n'.join(failures) or 'RELOAD-CHILD OK')
    return 1 if failures else 0


MUTANTS = [
    # The native history never adopts a record's exact master capture.
    ('narwhal3d/native_history.py', '            self._adopt_masters(payload, value)',
     '            pass'),
    # Adoption keeps the Python release alive (the capture would be released twice).
    ('narwhal3d/kernel/__init__.py', '        self._finalizer.detach()', '        pass'),
    # Undo no longer restores the record's native capture.
    ('narwhal3d/model.py', "kernel.master_store_restore(masters, (entry['geometry'] for",
     "(lambda *a: 0)(masters, (entry['geometry'] for"),
    # A stale decoded shape is served for a handle the store no longer holds.
    ('narwhal3d/kernel/__init__.py',
     '        return None  # the authority holds no master',
     '        return next((v for (k, _g), v in _DECODED.items() if k == key), None)  #'),
    # The history does not drive restore: the host restores by capture handle again.
    ('narwhal3d/kernel/__init__.py', '        self._history = restore', '        pass'),
    # The history restore drops the key list (entries are not reinstated).
    ('narwhal3d/kernel/__init__.py', "            return self._history(data, b'')[0] if data else 0",
     "            return self._history(b'', b'')[0] if data else 0"),
    # The history restore drops the object list (bindings stay as they are).
    ('narwhal3d/kernel/__init__.py', "            return self._history(b'', data)[1]",
     "            return self._history(b'', b'')[1]"),
    # A refusal is swallowed instead of raised by name.
    ('narwhal3d/native_history.py', '                raise HistoryError(code)',
     '                return 0, 0'),
    # Undo forgets the record's object bindings.
    ('narwhal3d/kernel/__init__.py', '        snapshot.restore_objects(objects)', '        pass'),
    # A changed copy rewrites the shared key instead of publishing a new one.
    ('narwhal3d/kernel/__init__.py', '    key = f"m-{uuid.uuid4().hex}"\n    _publish_master(key, shape)',
     '    key = master_key_of(proxy) or f"m-{uuid.uuid4().hex}"\n    _evict(key)\n'
     '    _publish_master(key, shape)'),
    # -- production object-binding hooks: each dropped in turn --
    # Add / paste / replace no longer binds the new object.
    ('narwhal3d/model.py', '                _bind_added(self, str(r), a, k)', '                pass'),
    # Delete no longer releases the object's binding.
    ('narwhal3d/model.py', '                _unbind_deleted(self, str(a[0] if a else k["id"]))',
     '                pass'),
    # A re-copied (in-place edited) object is not rebound at the record boundary.
    ('narwhal3d/model.py', '        if kernel is not None:\n            _bind(kernel, oid, g)',
     '        if False:\n            pass'),
    # The snapshot keeps bindings of objects no longer in the document.
    ('narwhal3d/model.py', '                _unbind(binding, oid)', '                pass'),
    # Native adapter edits are not projected onto the bindings.
    ('narwhal3d/model.py', '                _unbind(kernel, oid)\n            else:\n'
     '                _bind(kernel, oid, fobj.Geometry)',
     '                pass\n            else:\n                pass'),
    # Undo/Redo does not return objects to the record's bindings.
    ('narwhal3d/model.py', '            binding.master_store_restore(masters, (), objects=ever)',
     '            pass'),
    # Publishing a document (File > Open / New) does not claim its bindings.
    ('narwhal3d/state.py', '            model.rebind_object_masters()', '            pass'),
    # A committed reload does not bind the reopened document.
    ('narwhal3d/narwhal_document.py', '        model.rebind_object_masters()', '        pass'),
    # Any model -- a library candidate too -- writes the document's bindings.
    ('narwhal3d/model.py', '    if app is not None and getattr(app, "model", None) is not model:',
     '    if False:'),
    # A document switch does not release the closed document's bindings.
    ('narwhal3d/model.py', '    for oid in tuple(live):\n        kernel.unbind_object(oid)',
     '    for oid in ():\n        pass'),
    # A garbage-collected owner leaves its objects bound (their masters pinned forever).
    ('narwhal3d/model.py', '    if _BINDINGS["owner"] is not ref:\n        return',
     '    if True:\n        return'),
    # A released master still bound at collection time is forgotten, never collected.
    ('narwhal3d/kernel/__init__.py', '                _MASTER_DEFERRED.add(key)',
     '                pass'),
    # -- A1 step 3: failed-command rollback through a native rollback scope --
    # The rollback scope drops the key list (entries are not reinstated).
    ('narwhal3d/kernel/__init__.py',
     "return master_store().rollback_restore(self.token, keys=data)[0] if data else 0",
     "return master_store().rollback_restore(self.token, keys=b'')[0] if data else 0"),
    # The rollback scope drops the object list (bindings stay as the command left them).
    ('narwhal3d/kernel/__init__.py',
     "        return master_store().rollback_restore(self.token, objects=data)[1]",
     "        return 0"),
    # Closing a scope no longer frees its capture natively.
    ('narwhal3d/kernel/__init__.py', '                master_store().rollback_release(token)',
     '                pass'),
    # A rollback restores from the snapshot's own capture instead of its scope.
    ('narwhal3d/model.py',
     "        masters = rollback if rollback is not None else getattr(snap, 'masters', None)",
     "        masters = getattr(snap, 'masters', None)"),
    # The failed paste rolls back without its scope.
    ('narwhal3d/commands.py', '        ctx.model.restore(before, rollback)\n        materials',
     '        ctx.model.restore(before)\n        materials'),
    # The failed paste never closes its scope.
    ('narwhal3d/commands.py', '    finally:\n        if rollback is not None:\n            rollback.release()\n\n\ndef _remove_clipboard',
     '    finally:\n        pass\n\n\ndef _remove_clipboard'),
]


def _rerun_command():
    """Re-run this suite (without --mutations) in the interpreter running it now."""
    try:
        import bpy
    except ImportError:
        return [sys.executable, '-B', __file__]
    return [bpy.app.binary_path, '-b', '--factory-startup', '--python-exit-code', '1',
            '--python', __file__]


def _child_args(*args):
    try:
        import bpy  # noqa: F401
    except ImportError:
        return list(args)
    return ['--', *args]


def run_mutations():
    failures = []
    for rel, old, new in MUTANTS:
        path = ROOT / rel
        source = path.read_text()
        assert source.count(old) == 1, (rel, old)
        path.write_text(source.replace(old, new))
        try:
            result = subprocess.run(_rerun_command(), capture_output=True, text=True)
        finally:
            path.write_text(source)
        verdict = 'RED' if result.returncode else 'GREEN (survived!)'
        print(f'mutant {rel} [{new.splitlines()[0][:60]}]: {verdict}')
        if not result.returncode:
            failures.append(rel)
    return failures


if __name__ == '__main__':
    argv = sys.argv[sys.argv.index('--') + 1:] if '--' in sys.argv else sys.argv[1:]
    if '--mutations' in argv:
        sys.exit(1 if run_mutations() else 0)
    if '--reload-child' in argv:
        sys.exit(reload_child(argv[argv.index('--reload-child') + 1]))
    outcome = unittest.main(argv=[sys.argv[0]], exit=False).result
    sys.exit(0 if outcome.wasSuccessful() else 1)
