"""Opt-in, main-thread application metadata reads for the private automation channel.

Python is required for Blender/rhino3dm integration, not geometry computation or a
competing protocol/security system. No UI imports, registration, document loading,
geometry measurements, recipe reconstruction or mutation are performed here.
"""
from __future__ import annotations

import itertools
import json
import math
import re
import sys
import threading

MAX_SCAN = 10_000
MAX_SELECTION = 64
MAX_SELECTION_BYTES = 48 * 1024
MAX_NAME = 256
MAX_PAGE = 32
MAX_CONTEXT_BYTES = 48 * 1024
NIL_UUID = "00000000-0000-0000-0000-000000000000"
# MEASURED: subobject.py's canonical selection kinds; no geometry/UI import.
COMPONENT_TYPES = frozenset({"Segment", "Face", "Edge", "Vertex"})
TOOLS = frozenset({
    "narwhal.application_info", "narwhal.document_summary",
    "narwhal.selection_summary", "narwhal.object_summary",
    "narwhal.objects", "narwhal.layers", "narwhal.groups",
    "narwhal.workspace", "narwhal.components", "narwhal.capabilities",
})
SAFE_ERRORS = frozenset({
    "tool_not_allowed", "invalid_arguments", "scan_limit", "object_not_found",
    "selection_unavailable", "application_unavailable", "read_failed",
    "result_too_large", "capability_manifest_unsupported_version",
})
_UUID = re.compile(r"[0-9a-fA-F]{8}(?:-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12}\Z")


class ReadError(Exception):
    """Only static codes from SAFE_ERRORS may cross the channel."""


def require_main_thread():
    if threading.current_thread() is not threading.main_thread():
        raise RuntimeError("main_thread_required")


def validate_arguments(tool, arguments):
    if type(tool) is not str or tool not in TOOLS:
        raise ReadError("tool_not_allowed")
    if type(arguments) is not dict:
        raise ReadError("invalid_arguments")
    if tool == "narwhal.capabilities":
        if set(arguments) - {"expected_version"}:
            raise ReadError("invalid_arguments")
        if "expected_version" in arguments:
            version = arguments["expected_version"]
            if type(version) is not int or version < 1:
                raise ReadError("invalid_arguments")
    elif tool == "narwhal.object_summary":
        if set(arguments) != {"object_id"}:
            raise ReadError("invalid_arguments")
        value = arguments["object_id"]
        if type(value) is not str or not _UUID.fullmatch(value):
            raise ReadError("invalid_arguments")
    elif tool in {"narwhal.objects", "narwhal.layers", "narwhal.groups"}:
        if (set(arguments) != {"offset", "limit"}
                or type(arguments["offset"]) is not int
                or not 0 <= arguments["offset"] <= MAX_SCAN
                or type(arguments["limit"]) is not int
                or not 1 <= arguments["limit"] <= MAX_PAGE):
            raise ReadError("invalid_arguments")
    elif arguments:
        raise ReadError("invalid_arguments")


def _text(value):
    if value is None:
        return ""
    if type(value) is not str:
        raise ReadError("read_failed")
    return value[:MAX_NAME]


def _object_id(attrs):
    value = str(attrs.Id)
    if not _UUID.fullmatch(value):
        raise ReadError("read_failed")
    return value.lower()


def _document_angle_tolerance_degrees(model):
    """Host SDK getter: read angle tolerance via NarwhalModel or File3dmSettings radians."""
    getter = getattr(model, "angle_tolerance_degrees", None)
    if callable(getter):
        value = float(getter())
    else:
        settings = getattr(getattr(model, "file", None), "Settings", None)
        radians = getattr(settings, "ModelAngleToleranceRadians", None)
        if radians is None:
            return None
        value = math.degrees(float(radians))
    if not math.isfinite(value) or value <= 0.0:
        raise ReadError("read_failed")
    return value


def _document_relative_tolerance(model):
    """Host SDK getter: read relative tolerance via NarwhalModel or File3dmSettings."""
    getter = getattr(model, "relative_tolerance", None)
    if callable(getter):
        value = float(getter())
    else:
        settings = getattr(getattr(model, "file", None), "Settings", None)
        raw = getattr(settings, "ModelRelativeTolerance", None)
        if raw is None:
            return None
        value = float(raw)
    if not math.isfinite(value) or value <= 0.0:
        raise ReadError("read_failed")
    return value


class _SparseGroupTable(Exception):
    """Internal signal that a group table has deleted-index holes."""


class ApplicationReader:
    """Bounded metadata only; native wrappers never escape read().

    Selection is whole-object scope, at most 65 iterator probes and 10,000 document
    rows, with at most 48 KiB of ASCII-escaped compact JSON including all result
    fields. ctx.selected_objects() itself currently builds a Blender selection list;
    this adapter cannot bound that upstream allocation without changing its API.
    """

    def __init__(self, app_state, application_version: str, *, component_snapshot=None,
                 workspace_snapshot=None):
        require_main_thread()
        if (type(application_version) is not str or not application_version
                or len(application_version) > MAX_NAME):
            raise ValueError("invalid_application_version")
        if component_snapshot is not None and not callable(component_snapshot):
            raise ValueError("invalid_component_snapshot")
        if workspace_snapshot is not None and not callable(workspace_snapshot):
            raise ValueError("invalid_workspace_snapshot")
        self._app = app_state
        self._version = application_version
        self._component_snapshot = component_snapshot
        self._workspace_snapshot = workspace_snapshot
        from .ai_workspace import WorkspaceSnapshots
        self._snapshots = WorkspaceSnapshots(app_state)

    def read(self, tool, arguments):
        require_main_thread()
        validate_arguments(tool, arguments)
        if not self._snapshots.current():
            raise ReadError("application_unavailable")
        try:
            if tool == "narwhal.capabilities":
                # Metadata-safe projection: Rust generates the manifest for the
                # metadata_only scope (modeling unavailable, named blocker);
                # no session, document state or authority crosses this call.
                import ctypes
                from .ai_assistant import _load_workflow_library
                payload = {"op": "capability_manifest", "scope": "metadata_only"}
                if "expected_version" in arguments:
                    payload["expected_version"] = arguments["expected_version"]
                raw = json.dumps(payload, ensure_ascii=False, allow_nan=False,
                                 separators=(",", ":")).encode()
                lib = _load_workflow_library()
                output = ctypes.create_string_buffer(524288)
                size = lib.narwhal_workflow_json(0, raw, len(raw), output, len(output))
                if not 0 < size <= len(output):
                    raise ReadError("read_failed")
                result = json.loads(output.raw[:size].decode("utf-8"))
                if result.get("status") == "failed":
                    code = result.get("code")
                    raise ReadError(code if code in SAFE_ERRORS else "read_failed")
                return result["manifest"]
            if tool == "narwhal.application_info":
                # Blender has already loaded bpy. Importing the application package or
                # UI to discover a version would introduce unwanted startup side effects.
                bpy = sys.modules.get("bpy")
                if bpy is None:
                    raise ReadError("application_unavailable")
                return {"application_version": self._version,
                        "blender_version": _text(bpy.app.version_string),
                        "permissions": {"read_only": True, "mutations": False}}
            model = self._app.model
            if tool == "narwhal.document_summary":
                tolerance = float(model.absolute_tolerance())
                if not math.isfinite(tolerance):
                    raise ReadError("read_failed")
                return {"object_count": model.object_count(),
                        "layer_count": len(model.file.Layers),
                        "unit_system": _text(model.unit_system()),
                        "tolerance": tolerance,
                        "angle_tolerance_degrees": _document_angle_tolerance_degrees(model),
                        "relative_tolerance": _document_relative_tolerance(model),
                        "current_layer_index": int(model.current_layer_index),
                        "title": _text(self._app.doc_title()),
                        "modified": bool(self._app.doc_modified()), "revision": None}
            if tool == "narwhal.objects":
                return self._page(model.file.Objects, "objects", arguments, self._object)
            if tool == "narwhal.groups":
                result = self._groups(model, arguments)
                if not self._snapshots.current():
                    raise ReadError("application_unavailable")
                return result
            if tool == "narwhal.layers":
                result = self._page(model.file.Layers, "layers", arguments, self._layer)
                if self._snapshots.ready():
                    flags = self._snapshots.layer_flags([row["layer_id"] for row in result["layers"]])
                    for row in result["layers"]:
                        row["effective_flags"] = flags[row["layer_id"]]
                    while result["layers"] and self._encoded_size(result) > MAX_CONTEXT_BYTES:
                        result["layers"].pop()
                        end = result["offset"] + len(result["layers"])
                        result.update(next_offset=end if end <= MAX_SCAN else None,
                                      truncated=True, truncation_reason="byte_limit")
                if not self._snapshots.current():
                    raise ReadError("application_unavailable")
                return result
            if tool == "narwhal.workspace":
                return self._workspace(model)
            if tool == "narwhal.components":
                return self._components()
            objects = model.file.Objects
            if len(objects) > MAX_SCAN:
                raise ReadError("scan_limit")
            if tool == "narwhal.selection_summary":
                return self._selection(model, objects)
            wanted = arguments["object_id"].lower()
            for obj in itertools.islice(objects, MAX_SCAN):
                if _object_id(obj.Attributes) == wanted:
                    result = self._object(obj)
                    result['revision_token'] = document_revision_token(self._app, wanted)
                    return result
            raise ReadError("object_not_found")
        except ReadError as exc:
            code = exc.args[0] if exc.args else None
            raise ReadError(code if type(code) is str and code in SAFE_ERRORS
                            else "read_failed") from None
        except Exception:
            raise ReadError("read_failed") from None

    @staticmethod
    def snapshot_contract():
        """OURS: Main's optional ``component_snapshot(*, limit=32)`` contract.

        Called once, synchronously on the main thread. Return None when unavailable,
        or exactly {"components": list, "truncated": bool}, with at most limit rows.
        Each row is exactly {"object_id": UUID string, "component_type": canonical
        Segment/Face/Edge/Vertex, "component_index": nonnegative int32}. IDs refer
        to the current File3dm, indices to canonical topology, NEVER display facets.
        Main must resolve names to UUIDs and report unknown/stale mappings as None,
        not empty selection. An available empty list means known empty selection.
        Truncated means additional selected components were omitted. Control grips
        are not covered by this subobject contract (their UI getter prunes state).

        The callback must bound upstream work, not build a full selection then slice;
        must not register/import UI, prune selection, compute geometry or mutate any
        state. This adapter validates/copies metadata, not topology or authorization.
        No independent revision counter, snapshot cache or action permission exists.

        Optional ``workspace_snapshot()`` is called once per valid workspace read,
        on the main thread, with no arguments. Return None or EXACTLY:
        {"cplane": frame_or_none, "view": view_or_none, "command_phase": str_or_none}.
        A frame is exactly {"origin": list3, "xaxis": list3, "yaxis": list3,
        "zaxis": list3}; each list contains three finite builtin int/float values,
        never bools. A view is exactly {"name": str (<=256 characters),
        "projection": "PERSP" | "ORTHO" | "CAMERA"}. command_phase is a string
        of <=64 characters or None. All three keys are required; extras anywhere
        are rejected. No coordinates are calculated, normalized or coerced here.
        Main owns canonical API reads and bounds upstream cost without state edits.

        Non-null values populate result.cplane, result.view and
        result.active_command.phase as {"available": True, "value": copied_value,
        "provenance": {"source": "workspace_snapshot", ...}}. Null values stay
        unavailable, with no value or snapshot provenance. With no callback the
        original unavailable reasons are preserved. Callback None/null fields use
        reason "workspace_snapshot_unavailable". Model/command-name provenance
        remains canonical; a callback cannot override those fields. This is a
        live metadata read, not an atomic snapshot or execution authorization.
        """
        return {"limit": MAX_PAGE, "component_types": sorted(COMPONENT_TYPES)}

    @staticmethod
    def _provenance(source):
        return {"source": source, "consistency": "live_not_snapshot",
                "geometry_measured": False}

    @staticmethod
    def _unavailable(reason):
        return {"available": False, "reason": reason}

    @staticmethod
    def _encoded_size(value):
        return len(json.dumps(value, ensure_ascii=True, allow_nan=False,
                              separators=(",", ":")).encode("ascii"))

    def _page(self, table, key, arguments, describe, *, max_bytes=None):
        """MEASURED: rhino3dm 8.35 supports both native tables' __getitem__.

        At most limit native rows are requested, never a Python prefix scan, model
        snapshot/Encode or whole-table conversion. Native internal lookup complexity
        is not asserted. Positions are live table offsets, NOT stable identifiers;
        UUIDs are stable. Concurrent edits between requests may change ordering.
        If the next offset exceeds the schema's 10000 ceiling, report truncation
        with no resumable cursor rather than emitting invalid arguments.
        """
        offset, limit = arguments["offset"], arguments["limit"]
        total = len(table)
        result = {key: [], "offset": offset, "limit": limit, "total_count": total,
                  "next_offset": MAX_SCAN, "truncated": False,
                  "truncation_reason": "offset_limit",
                  "provenance": dict(self._provenance("NarwhalModel.file." + key.title()),
                                     access="indexed")}
        # Reserve the longest pagination shell before adding bounded metadata rows.
        size = self._encoded_size(result)
        byte_limited = False
        for index in range(offset, min(total, offset + limit)):
            entry = describe(table[index])
            cost = self._encoded_size(entry) + bool(result[key])
            if size + cost > MAX_CONTEXT_BYTES:
                byte_limited = True
                break
            if max_bytes is not None and size + cost > max_bytes:
                byte_limited = True
                break
            result[key].append(entry)
            size += cost
        end = offset + len(result[key])
        more = end < total
        result["truncated"] = more
        result["next_offset"] = end if more and end <= MAX_SCAN else None
        result["truncation_reason"] = (
            "offset_limit" if more and end > MAX_SCAN else
            "byte_limit" if byte_limited else "page_limit" if more else None)
        return result

    @staticmethod
    def _group_table_index(group, fallback_index):
        raw_index = getattr(group, "Index", None)
        return raw_index if type(raw_index) is int and raw_index >= 0 else fallback_index

    def _verify_dense_group_slot(self, groups_table, index):
        group = groups_table[index]
        if group is None or self._group_table_index(group, index) != index:
            raise _SparseGroupTable
        return group

    def _assert_dense_group_prefix(self, groups_table, offset):
        # Real native group tables expose FindIndex and may have deleted holes
        # anywhere before offset; verify index 0 and offset - 1 before trusting
        # groups_table[offset..] on mock/unmarked tables as ordinal positions.
        if callable(getattr(groups_table, "FindIndex", None)):
            raise _SparseGroupTable
        if offset > 0 and not isinstance(groups_table, (list, tuple)):
            self._verify_dense_group_slot(groups_table, 0)
            if offset > 1:
                self._verify_dense_group_slot(groups_table, offset - 1)

    def _read_sparse_group_page(self, groups_table, offset, limit):
        finder = getattr(groups_table, "FindIndex", None)
        if callable(finder):
            # MEASURED: SDK iteration raises at deleted slots too. Only indexed
            # SDK probes can cross holes; stop at the established scan ceiling.
            end = min(len(groups_table), offset + limit)
            ordinal = 0
            for index in range(MAX_SCAN):
                if ordinal >= end:
                    return
                try:
                    group = finder(index)
                except IndexError:
                    continue
                if group is None:
                    continue
                if ordinal >= offset:
                    yield group
                ordinal += 1
            if ordinal >= end:
                return
            raise ReadError("scan_limit")
        try:
            yield from itertools.islice(groups_table, offset, offset + limit)
        except Exception as exc:
            raise ReadError("read_failed") from exc

    def _groups(self, model, arguments):
        # SDK traversal only: Rust owns identities, membership, truncation and JSON.
        table = model.file.Groups
        total = len(table)
        offset, limit = arguments["offset"], arguments["limit"]
        end = min(total, offset + limit)
        rows = []
        objects = []
        total_objects = 0
        if offset < end:
            source = model.file.Objects
            total_objects = len(source)
            if total_objects > MAX_SCAN:
                raise ReadError("scan_limit")
            source_iter = ((source[i] for i in range(total_objects))
                           if hasattr(source, "__getitem__") else itertools.islice(source, MAX_SCAN))
            for obj in source_iter:
                if obj is None:
                    continue
                attrs = getattr(obj, "Attributes", None)
                if attrs is None:
                    continue
                getter = getattr(attrs, "GetGroupList2", None)
                indices = getter() if callable(getter) else []
                raw_id = getattr(attrs, "Id", None)
                objects.append({"object_id": None if raw_id is None else str(raw_id),
                                "group_indices": list(indices or []),
                                "missing": bool(getattr(obj, "missing", False))})
            def dense_groups():
                self._assert_dense_group_prefix(table, offset)
                for index in range(offset, end):
                    yield self._verify_dense_group_slot(table, index)

            def extract(groups):
                rows.clear()
                page = None
                for ordinal, group in enumerate(groups, offset):
                    rows.append({"index": self._group_table_index(group, ordinal),
                                 "id": str(getattr(group, "Id", "")),
                                 "name": group.Name})
                    page = self._snapshots.groups_page(
                        offset, limit, total, total_objects, rows, objects, prefix=True)
                    if len(page["groups"]) < len(rows):
                        return page
                # A short SDK traversal is not a truthful complete page.
                if len(rows) != end - offset:
                    raise ReadError("read_failed")
                return page

            try:
                return extract(dense_groups())
            except (_SparseGroupTable, IndexError):
                return extract(self._read_sparse_group_page(table, offset, limit))
        return self._snapshots.groups_page(offset, limit, total, total_objects, rows, objects)

    @staticmethod
    def _layer(layer):
        return {"layer_id": _object_id(layer), "index": int(layer.Index),
                "name": _text(layer.Name), "parent_layer_id": str(layer.ParentLayerId),
                "visible_local": bool(layer.Visible), "locked_local": bool(layer.Locked),
                "effective_flags": {"available": False,
                                    "reason": "inherited_flags_not_resolved"}}

    def _workspace(self, model):
        """Read canonical model accessors and AppState's live command reference.

        Command.step_index alone is not a phase API (pending options and variable
        point commands differ). UI.active_cplane/get_cplane/active_pane_area exist,
        but require initialized UI context and may default when no pane exists;
        importing UI here is forbidden. Do not substitute a fabricated World Top.
        """
        tolerance = float(model.absolute_tolerance())
        if not math.isfinite(tolerance):
            raise ReadError("read_failed")
        command = self._app.active_command
        result = {"unit_system": _text(model.unit_system()), "tolerance": tolerance,
                "angle_tolerance_degrees": _document_angle_tolerance_degrees(model),
                "relative_tolerance": _document_relative_tolerance(model),
                "current_layer_index": int(model.current_layer_index),
                "active_command": {"busy": command is not None,
                                   "name": _text(command.name) if command is not None else None,
                                   "phase": self._unavailable("canonical_phase_read_api_unavailable")},
                "cplane": self._unavailable("ui_snapshot_not_connected"),
                "view": self._unavailable("ui_snapshot_not_connected"),
                "provenance": self._provenance("NarwhalModel/AppState.active_command")}
        snapshot_reader = self._workspace_snapshot
        if snapshot_reader is None and self._snapshots.ready():
            snapshot_reader = self._snapshots.workspace
        if snapshot_reader is not None:
            snapshot = snapshot_reader()
            self._validate_workspace_snapshot(snapshot)
            frame = snapshot["cplane"] if snapshot is not None else None
            view = snapshot["view"] if snapshot is not None else None
            phase = snapshot["command_phase"] if snapshot is not None else None
            # Copy only after the whole snapshot passes its exact bounded schema.
            result["cplane"] = self._workspace_value(
                {key: list(value) for key, value in frame.items()} if frame is not None else None)
            result["view"] = self._workspace_value(dict(view) if view is not None else None)
            result["active_command"]["phase"] = self._workspace_value(phase)
        if self._snapshots.ready():
            index = int(model.current_layer_index)
            if 0 <= index < len(model.file.Layers):
                layer_id = str(model.file.Layers[index].Id)
                result["current_layer_effective"] = self._snapshots.layer_flags([layer_id])[layer_id]
            else:
                result["current_layer_effective"] = self._unavailable("current_layer_missing")
        if not self._snapshots.current():
            raise ReadError("application_unavailable")
        return result

    @staticmethod
    def _validate_workspace_snapshot(snapshot):
        if snapshot is None:
            return
        if (type(snapshot) is not dict or len(snapshot) != 3
                or set(snapshot) != {"cplane", "view", "command_phase"}):
            raise ReadError("read_failed")
        frame, view, phase = snapshot["cplane"], snapshot["view"], snapshot["command_phase"]
        if frame is not None:
            if (type(frame) is not dict or len(frame) != 4
                    or set(frame) != {"origin", "xaxis", "yaxis", "zaxis"}):
                raise ReadError("read_failed")
            for vector in frame.values():
                if type(vector) is not list or len(vector) != 3:
                    raise ReadError("read_failed")
                for coordinate in vector:
                    if type(coordinate) not in (int, float) or not math.isfinite(coordinate):
                        raise ReadError("read_failed")
        if view is not None:
            if (type(view) is not dict or len(view) != 2 or set(view) != {"name", "projection"}
                    or type(view["name"]) is not str or len(view["name"]) > MAX_NAME
                    or type(view["projection"]) is not str
                    or view["projection"] not in {"PERSP", "ORTHO", "CAMERA"}):
                raise ReadError("read_failed")
        if phase is not None and (type(phase) is not str or len(phase) > 64):
            raise ReadError("read_failed")

    def _workspace_value(self, value):
        if value is None:
            return self._unavailable("workspace_snapshot_unavailable")
        return {"available": True, "value": value,
                "provenance": self._provenance("workspace_snapshot")}

    def _components(self):
        provenance = self._provenance("component_snapshot")
        snapshot_reader = self._component_snapshot
        if snapshot_reader is None and self._snapshots.ready():
            snapshot_reader = self._snapshots.components
        if snapshot_reader is None:
            return dict(self._unavailable("component_snapshot_not_connected"),
                        provenance=provenance)
        snapshot = snapshot_reader(limit=MAX_PAGE)
        if not self._snapshots.current():
            raise ReadError("application_unavailable")
        if snapshot is None:
            return dict(self._unavailable("canonical_components_unavailable"),
                        provenance=provenance)
        if (type(snapshot) is not dict or set(snapshot) != {"components", "truncated"}
                or type(snapshot["components"]) is not list
                or len(snapshot["components"]) > MAX_PAGE
                or type(snapshot["truncated"]) is not bool):
            raise ReadError("read_failed")
        entries = []
        for entry in snapshot["components"]:
            if (type(entry) is not dict
                    or set(entry) != {"object_id", "component_type", "component_index"}
                    or type(entry["object_id"]) is not str
                    or not _UUID.fullmatch(entry["object_id"])
                    or type(entry["component_type"]) is not str
                    or entry["component_type"] not in COMPONENT_TYPES
                    or type(entry["component_index"]) is not int
                    or not 0 <= entry["component_index"] <= 2_147_483_647):
                raise ReadError("read_failed")
            entries.append(dict(entry, object_id=entry["object_id"].lower()))
        result = {"available": True, "scope": "subobjects", "components": entries,
                  "truncated": snapshot["truncated"], "provenance": provenance}
        if self._encoded_size(result) > MAX_CONTEXT_BYTES:
            raise ReadError("result_too_large")
        return result

    def _selection(self, model, objects):
        selected = list(itertools.islice(self._app.ctx.selected_objects(), MAX_SELECTION + 1))
        truncated = len(selected) > MAX_SELECTION
        names = [ob.name for ob in selected[:MAX_SELECTION]]
        if any(type(name) is not str for name in names):
            raise ReadError("selection_unavailable")
        wanted = set(names)
        found = {}
        if wanted:
            for obj in itertools.islice(objects, MAX_SCAN):
                attrs = obj.Attributes
                oid = _object_id(attrs)
                name = model.blender_name_for(oid) or attrs.Name or ""
                if name not in wanted:
                    continue
                if name in found:
                    raise ReadError("selection_unavailable")
                found[name] = {"object_id": oid, "name": _text(attrs.Name),
                               "layer_index": int(attrs.LayerIndex)}
            if wanted != set(found):
                raise ReadError("selection_unavailable")
        result = {"scope": "whole_objects", "objects": [], "truncated": False}
        # Match the channel's ASCII escaping: a non-BMP character costs twelve
        # bytes, not one. Reserve the whole result shell (false is longer than true),
        # then count each record and comma once, leaving room for the reply envelope.
        encoder = json.JSONEncoder(ensure_ascii=True, allow_nan=False, separators=(",", ":"))
        encoded_size = len(encoder.encode(result).encode("ascii"))
        for name in dict.fromkeys(names):
            entry = found[name]
            entry_size = len(encoder.encode(entry).encode("ascii")) + (1 if result["objects"] else 0)
            if encoded_size + entry_size > MAX_SELECTION_BYTES:
                truncated = True
                break
            result["objects"].append(entry)
            encoded_size += entry_size
        result["truncated"] = truncated
        return result

    @staticmethod
    def _object(obj):
        from . import kernel

        attrs = obj.Attributes
        geom = obj.Geometry
        declared = kernel.representation_of(geom)
        master_present = kernel.master_of(geom) is not None
        missing = declared == kernel.ANALYTIC_MASTER and not master_present
        return {"object_id": _object_id(attrs), "name": _text(attrs.Name),
                "layer_index": int(attrs.LayerIndex), "storage_type": _text(type(geom).__name__),
                "representation_declared": declared, "master_present": master_present,
                "geometry_source": (None if missing else
                                    "occt_master" if master_present else "document_geometry"),
                "integrity": "missing_master" if missing else "not_audited"}


def read_object_summary_row(app_state, object_id):
    """Bounded SDK delegation for one object summary row; Rust owns pin policy."""
    require_main_thread()
    if type(object_id) is not str or not _UUID.fullmatch(object_id):
        raise ReadError("invalid_arguments")
    objects = app_state.model.file.Objects
    if len(objects) > MAX_SCAN:
        raise ReadError("scan_limit")
    wanted = object_id.lower()
    finder = getattr(objects, "FindId", None)
    if callable(finder):
        obj = finder(wanted)
        return None if obj is None else ApplicationReader._object(obj)
    for obj in itertools.islice(objects, MAX_SCAN):
        if _object_id(obj.Attributes) == wanted:
            return ApplicationReader._object(obj)
    return None


def document_revision_token(app_state, object_id):
    """OURS: fresh existing-registry canonical observation plus exact input master.

    Python only reaches the SDK/OCCT objects. Rust owns bounded witness admission,
    owner/epoch/input binding and hashing. No Encode, undo counter or cached receipt.
    """
    require_main_thread()
    model = app_state.model
    binding = getattr(model, '_object_registry', None)
    if binding is None or type(object_id) is not str or not _UUID.fullmatch(object_id):
        return None
    wanted = object_id.lower()
    obj = model.file.Objects.FindId(wanted)
    if obj is None:
        return None
    from . import kernel
    import importlib
    occt = importlib.import_module(".kernel.occt_backend", __package__)

    master = kernel.master_of(obj.Geometry)
    master_bytes = ''
    if master is not None:
        # Decode to a private copy before normalizing analysis cache flags. Never
        # mutate the live master (including its bookkeeping) to produce a witness.
        raw = bytes(occt.shape_to_bytes(master, triangles=False))
        if not raw or len(raw) > 8 * 1024 * 1024:
            return None
        private = occt.shape_from_bytes(raw)
        occt.document_clear_cache_flags(private)
        canonical = bytes(occt.shape_to_bytes(private, triangles=False))
        if not canonical or len(canonical) > 8 * 1024 * 1024:
            return None
        master_bytes = canonical.hex()
    return binding.verification_witness(
        wanted, _text(model.unit_system()), float(model.absolute_tolerance()), master_bytes)


def measure_current_geometry(app_state, object_id):
    """OURS: thin main-thread host adapter for exact geometry verification.

    Measures only the registered OCCT master (`kernel.master_of`), exact OCCT
    recipe shape for untagged-master `ANALYTIC` Breps, or exact `r3.Curve` math;
    display proxies and tessellated meshes are NEVER measured and always report
    `authoritative_exact_geometry=False`.
    """
    import importlib

    require_main_thread()
    if type(object_id) is not str or not _UUID.fullmatch(object_id):
        raise ReadError("invalid_arguments")
    wanted = object_id.lower()
    model = app_state.model
    file = model.file
    objects = file.Objects
    units = _text(model.unit_system())
    tolerance = float(model.absolute_tolerance())
    if not math.isfinite(tolerance) or tolerance <= 0.0:
        raise ReadError("read_failed")
    revision_token = document_revision_token(app_state, wanted)
    if revision_token is None:
        return None

    find_id = getattr(objects, "FindId", None)
    if callable(find_id):
        obj = find_id(wanted)
    else:
        if MAX_SCAN < len(objects):
            raise ReadError("scan_limit")
        obj = None
        for candidate in itertools.islice(objects, MAX_SCAN):
            if _object_id(candidate.Attributes) == wanted:
                obj = candidate
                break
    if obj is None:
        return None

    def non_authoritative():
        return {
            "object_id": wanted,
            "revision_token": revision_token,
            "units": units,
            "document_tolerance": tolerance,
            "authoritative_exact_geometry": False,
            "source": "document_geometry",
        }

    geom = getattr(obj, "Geometry", None)
    if geom is None or not bool(getattr(geom, "IsValid", False)):
        return non_authoritative()

    from . import kernel
    import rhino3dm as r3

    if isinstance(geom, r3.Mesh):
        return non_authoritative()

    if isinstance(geom, (r3.Brep, r3.Extrusion)):
        declared = kernel.representation_of(geom)
        if kernel.honesty_problem(geom) is not None or declared in (
            kernel.MESH_DERIVED,
            kernel.UNKNOWN,
        ):
            return non_authoritative()
        master = kernel.master_of(geom)
        occt = importlib.import_module(".kernel.occt_backend", __package__)
        if declared == kernel.ANALYTIC_MASTER:
            if master is None:
                return non_authoritative()
            shape = master
            solid_from_master = True
        else:
            solid_from_master = False
            if master is not None:
                shape = master
            else:
                recipe = kernel.recipe_of(geom)
                if recipe is None:
                    return non_authoritative()
                shape = occt.from_recipe(recipe)
        airtight = bool(occt.is_airtight(shape))
        master_solid = (
            bool(occt.solid_count(shape) == 1)
            if hasattr(occt, "solid_count")
            else airtight
        )
        solid = master_solid if solid_from_master else (
            bool(getattr(geom, "IsSolid", False)) and master_solid
        )
        face_types = {str(k): int(v) for k, v in occt.face_types(shape).items()}
        volume = float(occt.volume(shape))
        bounds = [[float(c) for c in pt] for pt in occt.tight_bbox(shape)]
        if document_revision_token(app_state, wanted) != revision_token:
            return non_authoritative()
        return {
            "object_id": wanted,
            "revision_token": revision_token,
            "units": units,
            "document_tolerance": tolerance,
            "authoritative_exact_geometry": True,
            "source": "occt_master",
            "solid": solid,
            "airtight": airtight,
            "face_types": face_types,
            "volume": volume,
            "bounds": bounds,
        }

    if isinstance(geom, r3.Curve):
        from . import arclength

        bbox = geom.GetBoundingBox()
        bounds = [
            [float(bbox.Min.X), float(bbox.Min.Y), float(bbox.Min.Z)],
            [float(bbox.Max.X), float(bbox.Max.Y), float(bbox.Max.Z)],
        ]
        curve_length = float(arclength.length_of(geom, tolerance=tolerance))
        if document_revision_token(app_state, wanted) != revision_token:
            return non_authoritative()
        return {
            "object_id": wanted,
            "revision_token": revision_token,
            "units": units,
            "document_tolerance": tolerance,
            "authoritative_exact_geometry": True,
            "source": "document_geometry",
            "bounds": bounds,
            "curve_length": curve_length,
        }

    return non_authoritative()
