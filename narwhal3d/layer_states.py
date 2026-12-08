"""Pure Layer State Manager model.

the reference CAD application help (MEASURED, ``commands/layer.htm#LayerStateManager``) says that
Layer State Manager saves the current layer settings under a typed name.  The
public document layer-record shape used here is also MEASURED from
``NarwhalModel.layer_records``: every record has ``Id``, ``Name``, ``Color``,
``Visible``, ``Locked``, ``PlotColor`` and ``PlotWeight``.

This module deliberately stores records and merges saved state collections; it
does not read `.3dm` files directly (the command/model layer owns `File3dm` I/O).

Collision policy for `.3dm` import is OURS (the help is silent): incoming state
names are matched case-insensitively after trimming whitespace via Rust
``native_units_layer_states``; existing states are preserved without overwriting
on name clash, non-colliding incoming states are merged in source order, and
skipped clashes are reported explicitly by name. Import is atomic all-or-nothing:
every state name, record, and target layer mapping is validated on a staged copy
before mutating the manager.

Layer-ID remapping on import is OURS (the help is silent): imported layer records
are matched to the current document's layers in Rust by canonical full path
(``Parent::Child``, case-insensitive, segment-trimmed) first, falling back to
unique leaf layer name only when no full-path match exists. Ambiguous matches
(multiple target layers sharing the same full path or leaf name, or multiple
source records mapping to one target layer) are refused explicitly by name with
no partial import.

Restore policy for layers added or removed after a save is OURS (the help is
silent): records are matched by ``Id``; existing live layers receive the
saved settings, new live layers are retained in their current order, and
saved layers absent from the live document are ignored.  No layer is silently
created or deleted.
"""
from __future__ import annotations

import copy


LAYER_FIELDS = (
    "Id", "Name", "Color", "Visible", "Locked", "PlotColor", "PlotWeight",
)


def _native_units_layer_states():
    if __package__:
        from . import native_units_layer_states
        return native_units_layer_states
    import importlib.util
    from pathlib import Path
    import sys

    name = "narwhal3d.native_units_layer_states"
    module = sys.modules.get(name)
    if module is None:
        spec = importlib.util.spec_from_file_location(
            name, Path(__file__).with_name("native_units_layer_states.py")
        )
        module = importlib.util.module_from_spec(spec)
        sys.modules[name] = module
        spec.loader.exec_module(module)
    return module


class LayerStateManager:
    """Ordered named, deep-copied layer-state snapshots."""

    __slots__ = ("_order", "_states")

    def __init__(self):
        self._order = []
        self._states = {}

    def __len__(self):
        return len(self._order)

    def list(self):
        """Return saved state names in save order."""
        return list(self._order)

    def save(self, name, layer_records):
        """Save an ordered layer-record sequence under ``name``.

        Names are unique (OURS); overwriting requires deleting first.  Both the
        input sequence and each returned record are independent deep copies.
        """
        key = self._key(name)
        if not key:
            raise ValueError("a layer state needs a non-blank name")
        if key in self._states:
            raise ValueError(f"a layer state called {name!r} already exists")
        records = _copy_records(layer_records)
        self._states[key] = (str(name), records)
        self._order.append(str(name))
        return copy.deepcopy(records)

    def restore(self, name, layer_records=None):
        """Return a saved state, optionally merged into live records.

        With no live records, returns the complete saved sequence.  With live
        records, applies saved fields to matching ``Id`` values while retaining
        live-only records and order.  The result never aliases either input.
        """
        key = self._key(name)
        if key not in self._states:
            raise ValueError(f"there is no layer state called {name!r}")
        saved = self._states[key][1]
        if layer_records is None:
            return copy.deepcopy(saved)
        live = _copy_records(layer_records)
        saved_by_id = {record["Id"]: record for record in saved}
        return [
            _merged_record(record, saved_by_id.get(record["Id"]))
            for record in live
        ]

    def rename(self, old, new):
        """Rename a saved state, preserving insertion order."""
        old_key = self._key(old)
        if old_key not in self._states:
            raise ValueError(f"there is no layer state called {old!r}")
        new_name = str(new)
        new_key = self._key(new_name)
        if not new_key:
            raise ValueError("a layer state needs a non-blank name")
        if new_key != old_key and new_key in self._states:
            raise ValueError(f"a layer state called {new!r} already exists")
        display, records = self._states.pop(old_key)
        self._states[new_key] = (new_name, records)
        for index, name in enumerate(self._order):
            if self._key(name) == old_key:
                self._order[index] = new_name
                break
        return new_name

    def delete(self, name):
        """Delete a saved state; return ``True`` on success."""
        key = self._key(name)
        if key not in self._states:
            raise ValueError(f"there is no layer state called {name!r}")
        self._states.pop(key)
        self._order = [n for n in self._order if self._key(n) != key]
        return True

    def to_dict(self):
        """Return a deterministic, JSON-serialisable representation."""
        return {
            "order": list(self._order),
            "states": {
                name: copy.deepcopy(self._states[self._key(name)][1])
                for name in self._order
            },
        }

    @classmethod
    def from_dict(cls, data):
        """Build a manager from :meth:`to_dict` output."""
        if not isinstance(data, dict) or set(data) != {"order", "states"}:
            raise ValueError("layer states require exactly 'order' and 'states'")
        order = data["order"]
        states = data["states"]
        if not isinstance(order, list) or not isinstance(states, dict):
            raise ValueError("layer state order/states have the wrong shape")
        result = cls()
        if len(order) != len(set(order)):
            raise ValueError("layer state names must be unique")
        for name in order:
            if name not in states:
                raise ValueError(f"layer state {name!r} is missing its records")
            result.save(name, states[name])
        if set(states) != set(order):
            raise ValueError("states contains a name absent from order")
        return result

    def merge_from(self, incoming, *, target_layers=None, source_layers=None):
        """Atomically merge non-colliding states from `incoming` using Rust policy.

        OURS:
        - All-or-nothing: every state name, record, and layer-ID mapping is
          validated on a staged copy before mutating ``self``; if any state is
          refused, zero states are added.
        - Name collisions (whitespace-trimmed, case-insensitive) keep the
          existing state untouched without overwriting; non-colliding states are
          appended in incoming order.
        - When ``target_layers`` is supplied, imported layer records are remapped
          to the target document's layer ``Id`` values by canonical full path
          first and unique leaf name second (via Rust), refusing ambiguous
          matches by name.
        Returns ``{"added": (...), "skipped": (...)}``.
        """
        if not isinstance(incoming, LayerStateManager):
            raise TypeError("incoming must be a LayerStateManager")
        native = _native_units_layer_states()

        incoming_names = incoming.list()
        decisions, added, skipped = native.plan_layer_state_import(
            self._order, incoming_names
        )

        # Stage the entire merge on an isolated copy so any refusal on a later
        # state leaves `self` completely untouched.
        staged = LayerStateManager.from_dict(self.to_dict())
        target_list = list(target_layers) if target_layers is not None else None
        if target_list is not None:
            target_paths = _layer_full_paths(target_list)
            target_names = [str(layer.get("Name", "")) for layer in target_list]
        else:
            target_paths = None
            target_names = None
        source_path_by_id = (
            _layer_full_path_map(source_layers) if source_layers is not None else {}
        )

        for name, decision in zip(incoming_names, decisions):
            if decision != native.DECISION_ADD:
                continue
            records = incoming.restore(name)
            if target_list is not None:
                records = _remap_state_records(
                    records,
                    target_list,
                    target_paths,
                    target_names,
                    source_path_by_id,
                    native,
                    state_name=name,
                )
            staged.save(name, records)

        # Commit atomically only after every incoming state validated cleanly.
        self._order = staged._order
        self._states = staged._states
        return {"added": added, "skipped": skipped}

    @staticmethod
    def _key(name):
        return str(name).strip().casefold()


def _copy_records(records):
    if not isinstance(records, (list, tuple)):
        raise ValueError("layer records must be an ordered list")
    copied = copy.deepcopy(list(records))
    seen = set()
    for record in copied:
        if not isinstance(record, dict) or set(record) != set(LAYER_FIELDS):
            raise ValueError(
                "each layer record must contain exactly "
                + ", ".join(LAYER_FIELDS))
        if record["Id"] in seen:
            raise ValueError("layer record Id values must be unique")
        seen.add(record["Id"])
        # JSON has no tuple type; restore the measured public shape for colors.
        for field in ("Color", "PlotColor"):
            if isinstance(record[field], list):
                record[field] = tuple(record[field])
    return copied


_ZERO_UUID = "00000000-0000-0000-0000-000000000000"


def _layer_full_paths(layer_records):
    """Derive hierarchical ``Parent::Child`` full paths for each layer record."""
    records = list(layer_records)
    by_id = {str(rec["Id"]): rec for rec in records if isinstance(rec, dict) and "Id" in rec}
    paths = []
    for rec in records:
        explicit = rec.get("FullPath") if isinstance(rec, dict) else None
        if explicit:
            paths.append(str(explicit))
            continue
        segments = []
        seen = set()
        cur = rec
        while isinstance(cur, dict):
            cur_id = str(cur.get("Id", ""))
            if cur_id and cur_id in seen:
                break
            if cur_id:
                seen.add(cur_id)
            segments.append(str(cur.get("Name", "")))
            parent_id = str(cur.get("ParentLayerId", "") or "")
            if not parent_id or parent_id == _ZERO_UUID or parent_id not in by_id:
                break
            cur = by_id[parent_id]
        segments.reverse()
        paths.append("::".join(segments))
    return paths


def _layer_full_path_map(layer_records):
    records = list(layer_records)
    paths = _layer_full_paths(records)
    return {
        str(rec["Id"]): path
        for rec, path in zip(records, paths)
        if isinstance(rec, dict) and "Id" in rec
    }


def _remap_state_records(
    records,
    target_list,
    target_paths,
    target_names,
    source_path_by_id,
    native,
    *,
    state_name,
):
    """Remap saved layer records' Id values onto matching target document layers."""
    source_paths = [
        source_path_by_id.get(str(rec["Id"]), str(rec["Name"])) for rec in records
    ]
    source_names = [str(rec["Name"]) for rec in records]
    mapped_indices = native.remap_layer_state_targets(
        target_paths,
        target_names,
        source_paths,
        source_names,
        state_name=state_name,
    )
    remapped = []
    for rec, target_idx in zip(records, mapped_indices):
        updated = copy.deepcopy(rec)
        if target_idx is not None:
            target = target_list[target_idx]
            updated["Id"] = str(target["Id"])
            updated["Name"] = str(target["Name"])
        remapped.append(updated)
    return remapped


def _merged_record(live, saved):
    if saved is None:
        return copy.deepcopy(live)
    merged = copy.deepcopy(live)
    for field in LAYER_FIELDS:
        merged[field] = copy.deepcopy(saved[field])
    return merged


def rules():
    """Return provenance for behavior that is not fully specified by help."""
    return {
        "save_current_layer_settings":
            "MEASURED (commands/layer.htm#LayerStateManager)",
        "record_fields":
            "MEASURED (NarwhalModel.layer_records: Id, Name, Color, Visible, "
            "Locked, PlotColor, PlotWeight)",
        "missing_and_new_layers":
            "OURS (help is silent: match Id; retain new; ignore missing)",
        "three_dm_import":
            "OURS (atomic all-or-nothing merge; keep existing on case-insensitive name "
            "collision without overwriting; merge non-colliding states in source order; "
            "remap imported layer IDs by full path then unique leaf name, refusing "
            "ambiguous matches by name)",
    }
