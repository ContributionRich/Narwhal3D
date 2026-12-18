"""Host payload/lifetime glue for the persistent Rust object registry.

Rust owns membership/order/names/display associations, dirty marks and snapshot
plans. Python only copies exact host objects and carries their immutable references
alongside the existing document/metadata Undo snapshot. No second history stack.
"""
from __future__ import annotations

from collections.abc import MutableMapping
import importlib.util
from pathlib import Path
import sys
import os
import weakref


def _load(leaf):
    name = 'narwhal3d.' + leaf
    module = sys.modules.get(name)
    if module is None:
        spec = importlib.util.spec_from_file_location(name, Path(__file__).with_name(leaf + '.py'))
        module = importlib.util.module_from_spec(spec)
        sys.modules[name] = module
        spec.loader.exec_module(module)
    return module


native = _load('native_object_registry')
observer_api = _load('native_document_observer')


class DisplayNames(MutableMapping):
    """Compatibility view; there is no independently writable Python name table."""
    def __init__(self, binding):
        self._binding = weakref.ref(binding)

    def binding(self):
        binding = self._binding()
        if binding is None:
            raise native.RegistryError('retired_display_view')
        return binding

    def _rows(self):
        binding = self.binding()
        if binding.suspended:
            return list(binding.restore_current.names.items())
        binding.sync()
        return [(row['id'], row['display']) for row in binding.native.rows() if row['display'] is not None]

    def __iter__(self):
        return iter(key for key, _ in self._rows())

    def __len__(self):
        return len(self._rows())

    def __getitem__(self, key):
        if not native._uuid(str(key)):
            raise KeyError(key)
        binding = self.binding()
        if binding.suspended:
            return binding.restore_current.names[str(key)]
        row = binding.row(str(key))
        if row is None or row['display'] is None:
            raise KeyError(key)
        return row['display']

    def __setitem__(self, key, value):
        binding = self.binding()
        if not binding.suspended:
            if binding.row(str(key)) is None:
                raise KeyError(key)
            binding.native.bind_display(str(key), value)

    def __delitem__(self, key):
        self[key]
        binding = self.binding()
        if not binding.suspended:
            binding.native.bind_display(str(key), None)

    def items(self):
        return self._rows()

    def values(self):
        return [value for _, value in self._rows()]

    def clear(self):
        binding = self.binding()
        if not binding.suspended:
            for key, _ in self._rows():
                binding.native.bind_display(key, None)

    def update(self, *args, **kwargs):
        if not self.binding().suspended:
            super().update(*args, **kwargs)


def _MIRROR_WITNESS():
    """The opt-in document mirror consumes each publication's NWOBS01/NWOBS02 witness; otherwise
    nothing retains it (it is O(document) bytes)."""
    return bool(os.environ.get('NARWHAL_DOCUMENT_MIRROR'))


class Binding:
    def __init__(self, model, file):
        self.model = weakref.ref(model)
        self.file = file
        self.observer = observer_api.load_observer()
        self.native = native.Registry()
        try:
            self.observer.bind_core(self.native._library)
            self.native.track()
        except BaseException:
            self.native.close()
            raise
        self.suspended = False
        self.restore_current = None
        self.restore_changes = None
        self.last_witness = None    # consumed by the opt-in document mirror (witness check)
        # Host-owned immutable geometry references, keyed by Rust-issued payload IDs.
        # This is not the object-membership index: the native snapshot plan selects it.
        self.payloads = {}
        self.attribute_holder = None
        self.names = DisplayNames(self)
        try:
            self.sync()
        except BaseException:
            self.native.close()
            raise

    def close(self):
        self.native.close()
        self.payloads.clear()

    def sync(self):
        if self.suspended:
            return self.native.info()
        return self.native.sync_index(self.observer.index(self.file))

    def verification_witness(self, object_id, units, tolerance, master):
        """Read-only host observation; Rust owns framing, admission and identity.

        No snapshot/publication, dirty clearing, revision increment or Undo entry.
        Never reuse last_witness: it may describe an earlier publication.
        """
        if self.suspended or self.file is not self.model().file:
            raise native.RegistryError('verification_document_unavailable')
        return self.native._observed(
            'verification_witness', self.observer.observe(self.file),
            revision=self.native.info()['revision'], id=object_id,
            units=units, tolerance=tolerance, master=master,
        )['revision_token']

    def mark(self, ids, moved=False):
        if not self.suspended:
            self.native.mark(ids, moved=moved)

    def mark_all(self):
        if not self.suspended:
            self.native.mark_all()

    def dirty(self):
        return dict(self.native.dirty()['rows'])

    def row(self, object_id):
        row = self.native.get(object_id)
        present = self.file.Objects.FindId(object_id) is not None
        # A display association is keyed by UUID, not by mutable object name or
        # geometry. Check membership via openNURBS' native UUID index; only a real
        # membership mismatch needs the complete name/index observation.
        if (row is not None) != present:
            self.sync()
            row = self.native.get(object_id)
        return row

    def count(self):
        host_count = self.observer.object_count(self.file)   # lights are not rows
        if self.suspended:
            return host_count
        info = self.native.info()
        if info['count'] != host_count:
            info = self.sync()
        return info['count']

    def find_name(self, name):
        self.sync()
        return self.native.find_name(name)

    def snapshot(self, build, *, rebuild=False):
        if self.suspended:
            return self.restore_current
        data = self.observer.observe(self.file)
        ticket = None
        model = self.model()
        rollback = None
        applying = False
        try:
            kernel = sys.modules.get("narwhal3d.kernel")
            if getattr(kernel, "_STORE", None) is not None:
                rollback = model.rollback_scope()
            ticket = self.native.capture(data, rebuild=rebuild)
            rows = self.native.rows(ticket=ticket.handle)
            names = {row['id']: row['display'] for row in rows if row['display'] is not None}
            entries = {}
            copied = 0
            model = self.model()
            for row in rows:
                key = row['payload']
                entry = self.payloads.get(key)
                if entry is None:
                    if self.attribute_holder is None:
                        self.attribute_holder = observer_api.r3.File3dm()
                    obj = self.file.Objects.FindId(row['id'])
                    if obj is None:
                        raise native.RegistryError('host_payload_missing')
                    entry = model._entry(obj, names)
                    entry['_registry_payload'] = key
                    copied += 1
                if entry['id'] != row['id']:
                    raise native.RegistryError('host_payload_owner_mismatch')
                entries[row['id']] = entry
            out = build(entries, names)
            master_index = model._snapshot_master_index(out)
            applying = True
            ticket.begin_apply()
            observed = self.observer.observe(self.file)
            ticket.commit_observed(observed)
            model._publish_snapshot_masters(master_index)
            # The master claim is a native call that receives witness bytes and holds no
            # handle to the File3dm, so the document is still exactly `observed`. A third
            # full serialization here measured ~1/3 of every Undo snapshot (BH-0023).
            self.native.check_observation(observed)
            self.last_witness = observed if _MIRROR_WITNESS() else None   # opt-in mirror only
            out.registry = self.native.snapshot()
            self.payloads = {entry['_registry_payload']: entry for entry in entries.values()}
            model.last_snapshot = ('full' if copied == len(entries) and copied else 'shared', copied)
            return out
        except BaseException:
            if applying:
                self.native.invalidate()
            elif ticket is not None and not ticket.closed:
                ticket.abort()
            if rollback is not None:
                rollback.restore()
            raise
        finally:
            if rollback is not None:
                rollback.release()
            self.attribute_holder = None

    def validate_snapshot(self, snapshot):
        saved = getattr(snapshot, 'registry', None)
        if not isinstance(saved, native.Snapshot) or saved.owner is not self.native or saved.closed:
            raise native.RegistryError('invalid_snapshot')

    def restore(self, snapshot, apply):
        self.validate_snapshot(snapshot)
        model = self.model()
        current = model.snapshot()
        ticket = self.native.prepare_restore(snapshot.registry)
        try:
            rows = self.native.rows(ticket=ticket.handle)
            entries = snapshot.by_id
            if len(entries) != len(rows) or any(
                row['id'] not in entries or entries[row['id']].get('_registry_payload') != row['payload']
                or entries[row['id']]['id'] != row['id'] for row in rows
            ):
                raise native.RegistryError('invalid_host_snapshot_payload')
            changes = self.native.restore_changes(ticket.handle)
        except BaseException:
            ticket.abort()
            raise
        compact = self.observer.compact_status()['available']
        ticket.begin_apply()
        self.suspended, self.restore_current, self.restore_changes = True, current, changes
        try:
            result = apply(snapshot)
            observed = self.observer.observe(self.file)
            ticket.commit_observed(observed)
            self.last_witness = observed if _MIRROR_WITNESS() else None   # opt-in mirror only
            model._order_dirty = self.native.order_pending()
            self.payloads = {entry['_registry_payload']: entry for entry in snapshot.by_id.values()}
            return result
        except BaseException:
            try:
                if compact:
                    # Reuse the existing native diff and exact pre-edit snapshot;
                    # no second geometry/history engine or archive fallback.
                    self.restore_changes = {
                        'removed': {oid: snapshot.names.get(oid) for oid in changes['added']},
                        'added': list(changes['removed']),
                    }
                    apply(current)
            except BaseException as recovery_error:
                raise native.RegistryError('compact_restore_rollback_failed') from recovery_error
            finally:
                self.native.invalidate()
            raise
        finally:
            self.suspended, self.restore_current, self.restore_changes = False, None, None
