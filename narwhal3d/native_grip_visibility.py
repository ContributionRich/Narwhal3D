"""Thin ctypes adapter to Rust UI grip visibility model (#825).

Reuses the shared `narwhal_ui_core` library handle. Automatic single-selection
grip visibility, PointsOff suppression reset, visible-grip pruning, print-pane
suppression, and per-row marker classification live in Rust
(`native/ui_core/src/ui_grip_visibility_model.rs`). Missing or ABI-mismatched
native support fails closed with `GripVisibilityNativeError`.
"""
from __future__ import annotations

import ctypes as C
import importlib.util
from pathlib import Path
import sys
import weakref

if __package__:
    from . import native_textfield as _editor
else:
    _name = "_narwhal_native_textfield"
    if _name not in sys.modules:
        _spec = importlib.util.spec_from_file_location(
            _name, Path(__file__).with_name("native_textfield.py"),
        )
        _mod = importlib.util.module_from_spec(_spec)
        sys.modules[_name] = _mod
        _spec.loader.exec_module(_mod)
    _editor = sys.modules[_name]

STATUS_OK, STATUS_ERR_ARG, STATUS_ERR_STALE, STATUS_ERR_SHORT = 0, 1, 2, 3
FLAG_HAS_PANE, FLAG_HAS_PRINT_PANE, FLAG_SEED_PREV_SELECTION = 1, 2, 4
ROW_DOCUMENT_POINT, ROW_CONTROL_POINT = 0, 1
CLASS_DEFAULT_POINT, CLASS_CONTROL_POINT, CLASS_ACTIVE_CONTROL_POINT = 0, 1, 2
MAX_ITEMS = 1_048_576
MAX_OBJ_TABLE_ENTRIES = 4 * MAX_ITEMS
MAX_PANE_TABLE_ENTRIES = 64
U32_MAX = 0xFFFF_FFFF
U64_MAX = 0xFFFF_FFFF_FFFF_FFFF


class GripVisibilityNativeError(RuntimeError):
    """Raised when native grip-visibility support is missing, invalid, or fails."""


class _GripKey(C.Structure):
    _fields_ = [("object_id", C.c_uint64), ("grip_index", C.c_uint32), ("reserved", C.c_uint32)]


class _PointRowInput(C.Structure):
    _fields_ = [("kind", C.c_uint32), ("grip_index", C.c_uint32), ("object_id", C.c_uint64)]


class _Request(C.Structure):
    _fields_ = [
        ("revision", C.c_uint64), ("pane", C.c_uint64), ("print_pane", C.c_uint64),
        ("flags", C.c_uint32), ("reserved", C.c_uint32),
        ("prev_selection_ptr", C.c_void_p), ("prev_selection_len", C.c_size_t),
        ("selection_ptr", C.c_void_p), ("selection_len", C.c_size_t),
        ("explicit_ptr", C.c_void_p), ("explicit_len", C.c_size_t),
        ("suppressed_ptr", C.c_void_p), ("suppressed_len", C.c_size_t),
        ("selected_grips_ptr", C.c_void_p), ("selected_grips_len", C.c_size_t),
        ("rows_ptr", C.c_void_p), ("rows_len", C.c_size_t),
        ("out_shown_ptr", C.c_void_p), ("out_shown_cap", C.c_size_t),
        ("out_suppressed_ptr", C.c_void_p), ("out_suppressed_cap", C.c_size_t),
        ("out_retained_grips_ptr", C.c_void_p), ("out_retained_grips_cap", C.c_size_t),
        ("out_row_classes_ptr", C.c_void_p), ("out_row_classes_cap", C.c_size_t),
    ]


class _Reply(C.Structure):
    _fields_ = [
        ("revision", C.c_uint64), ("shown_len", C.c_size_t), ("suppressed_len", C.c_size_t),
        ("retained_grips_len", C.c_size_t), ("row_classes_len", C.c_size_t),
        ("print_pane_suppressed", C.c_uint32), ("reserved", C.c_uint32),
    ]


_bound = None
_default_model = None
_default_epoch = 0
_default_obj_next = 1
_default_pane_next = 1


def library():
    global _bound
    try:
        lib = _editor.library()
    except Exception as exc:  # noqa: BLE001
        raise GripVisibilityNativeError(f"narwhal_ui_core unavailable: {exc}") from exc
    if _bound is lib:
        return lib
    try:
        lib.narwhal_ui_grip_visibility_abi.argtypes = []
        lib.narwhal_ui_grip_visibility_abi.restype = C.c_uint32
        abi = int(lib.narwhal_ui_grip_visibility_abi())
        if abi != 1:
            raise GripVisibilityNativeError(f"grip_visibility ABI mismatch: expected 1, got {abi}")
        lib.narwhal_ui_grip_visibility_create.argtypes = [C.POINTER(C.c_uint64)]
        lib.narwhal_ui_grip_visibility_create.restype = C.c_uint32
        lib.narwhal_ui_grip_visibility_destroy.argtypes = [C.c_uint64]
        lib.narwhal_ui_grip_visibility_destroy.restype = C.c_uint32
        lib.narwhal_ui_grip_visibility_update.argtypes = [
            C.c_uint64, C.POINTER(_Request), C.c_size_t, C.POINTER(_Reply), C.c_size_t,
        ]
        lib.narwhal_ui_grip_visibility_update.restype = C.c_uint32
    except GripVisibilityNativeError:
        raise
    except Exception as exc:  # noqa: BLE001
        raise GripVisibilityNativeError(f"narwhal_ui_core missing grip_visibility exports: {exc}") from exc
    _bound = lib
    return lib


def _destroy_handle(lib, handle: int) -> None:
    if handle:
        try:
            lib.narwhal_ui_grip_visibility_destroy(C.c_uint64(handle))
        except Exception:  # noqa: BLE001
            pass


def _check_len(name: str, count: int) -> int:
    if count < 0 or count > MAX_ITEMS:
        raise GripVisibilityNativeError(f"{name} length {count} exceeds bound {MAX_ITEMS}")
    return count


def _u64_buf(values: list[int]):
    n = _check_len("id_list", len(values))
    if not n:
        return None, 0, 0
    buf = (C.c_uint64 * n)(*values)
    return buf, C.addressof(buf), n


class _IdTable:
    """Bounded monotonic u64 table independent of display-label encoding.

    Keys are assigned strictly monotonic non-zero ``u64`` IDs so reclaimed or
    cleared entries never reuse a previously issued ID. Calling ``retain``
    after each native call reclaims keys no longer referenced by Rust state.
    """

    def __init__(self, max_entries: int = MAX_OBJ_TABLE_ENTRIES, next_id: int = 1) -> None:
        if max_entries < 1:
            raise ValueError("max_entries must be >= 1")
        if next_id < 1:
            raise ValueError("next_id must be >= 1")
        self._max_entries = max_entries
        self._to_id: dict[object, int] = {}
        self._to_key: dict[int, object] = {}
        self._next = next_id

    def __len__(self) -> int:
        return len(self._to_id)

    @property
    def max_entries(self) -> int:
        return self._max_entries

    @property
    def next_id(self) -> int:
        return self._next

    def id_for(self, key: object) -> int:
        oid = self._to_id.get(key)
        if oid is None:
            if len(self._to_id) >= self._max_entries:
                raise GripVisibilityNativeError(
                    f"id table size {len(self._to_id)} reached bound {self._max_entries}"
                )
            oid = self._next
            if oid > U64_MAX:
                raise GripVisibilityNativeError("id counter exhausted u64 range")
            self._next += 1
            self._to_id[key] = oid
            self._to_key[oid] = key
        return oid

    def key_for(self, oid: int) -> object:
        return self._to_key[oid]

    def retain(self, live_keys) -> int:
        """Reclaim entries not in `live_keys` without resetting `_next`."""
        if not self._to_id:
            return 0
        live = set(live_keys)
        if not live:
            dropped = len(self._to_id)
            self._to_id.clear()
            self._to_key.clear()
            return dropped
        dead = [k for k in self._to_id if k not in live]
        for k in dead:
            oid = self._to_id.pop(k)
            self._to_key.pop(oid, None)
        return len(dead)

    def clear(self) -> None:
        """Clear all active entries without resetting `_next`."""
        self._to_id.clear()
        self._to_key.clear()


class GripVisibilityNative:
    """Thin ctypes wrapper for one Rust `GripVisibilityState` handle."""

    def __init__(
        self,
        *,
        obj_next: int = 1,
        pane_next: int = 1,
        epoch: int = 1,
        max_obj_entries: int = MAX_OBJ_TABLE_ENTRIES,
        max_pane_entries: int = MAX_PANE_TABLE_ENTRIES,
    ) -> None:
        self._lib = library()
        h = C.c_uint64(0)
        st = int(self._lib.narwhal_ui_grip_visibility_create(C.byref(h)))
        if st != STATUS_OK or not h.value:
            raise GripVisibilityNativeError(f"grip_visibility_create failed (status={st})")
        self._handle = int(h.value)
        self._finalizer = weakref.finalize(self, _destroy_handle, self._lib, self._handle)
        self._rev = 0
        self._epoch = epoch
        self._obj_ids = _IdTable(max_entries=max_obj_entries, next_id=obj_next)
        self._pane_ids = _IdTable(max_entries=max_pane_entries, next_id=pane_next)
        self._live_obj_keys: set[object] = set()

    def _ensure_open(self) -> None:
        if not self._handle:
            raise GripVisibilityNativeError("grip_visibility handle is closed")

    def close(self) -> None:
        self._live_obj_keys.clear()
        self._obj_ids.clear()
        self._pane_ids.clear()
        if self._handle:
            h, self._handle = self._handle, 0
            self._finalizer.detach()
            self._lib.narwhal_ui_grip_visibility_destroy(C.c_uint64(h))

    def reset(self) -> None:
        """Reset native handle and clear ID tables while keeping IDs monotonic."""
        self._ensure_open()
        h_new = C.c_uint64(0)
        st = int(self._lib.narwhal_ui_grip_visibility_create(C.byref(h_new)))
        if st != STATUS_OK or not h_new.value:
            raise GripVisibilityNativeError(f"grip_visibility_create failed (status={st})")
        old_h = self._handle
        self._handle = int(h_new.value)
        self._finalizer.detach()
        self._finalizer = weakref.finalize(self, _destroy_handle, self._lib, self._handle)
        _destroy_handle(self._lib, old_h)
        self._rev = 0
        self._epoch += 1
        self._live_obj_keys.clear()
        self._obj_ids.clear()
        self._pane_ids.clear()

    def stats(self) -> dict[str, int]:
        return {
            "epoch": self._epoch,
            "revision": self._rev,
            "obj_entries": len(self._obj_ids),
            "pane_entries": len(self._pane_ids),
            "live_obj_keys": len(self._live_obj_keys),
            "next_obj_id": self._obj_ids.next_id,
            "next_pane_id": self._pane_ids.next_id,
            "closed": int(not self._handle),
        }

    def _run(
        self,
        *,
        selection_ids: list[int],
        explicit_ids: list[int],
        suppressed_ids: list[int],
        selected_grips: list[tuple[int, int]],
        rows: list[tuple[int, int, int]],
        prev_selection_ids: list[int] | None = None,
        pane_id: int | None = None,
        print_pane_id: int | None = None,
    ):
        if not self._handle:
            raise GripVisibilityNativeError("grip_visibility handle is closed")
        self._rev += 1
        flags = (
            (FLAG_HAS_PANE if pane_id is not None else 0)
            | (FLAG_HAS_PRINT_PANE if print_pane_id is not None else 0)
            | (FLAG_SEED_PREV_SELECTION if prev_selection_ids is not None else 0)
        )
        prev_buf, prev_ptr, prev_n = _u64_buf(prev_selection_ids or [])
        sel_buf, sel_ptr, sel_n = _u64_buf(selection_ids)
        exp_buf, exp_ptr, exp_n = _u64_buf(explicit_ids)
        sup_buf, sup_ptr, sup_n = _u64_buf(suppressed_ids)

        grip_n = _check_len("selected_grips", len(selected_grips))
        if grip_n:
            grip_buf = (_GripKey * grip_n)()
            for i, (oid, idx) in enumerate(selected_grips):
                if idx < 0 or idx > U32_MAX:
                    raise GripVisibilityNativeError(f"grip index out of u32 range: {idx}")
                grip_buf[i] = _GripKey(oid, idx, 0)
            grip_ptr = C.addressof(grip_buf)
        else:
            grip_buf, grip_ptr = None, 0

        row_n = _check_len("rows", len(rows))
        if row_n:
            row_buf = (_PointRowInput * row_n)()
            for i, (kind, idx, oid) in enumerate(rows):
                if idx < 0 or idx > U32_MAX:
                    raise GripVisibilityNativeError(f"row grip index out of u32 range: {idx}")
                row_buf[i] = _PointRowInput(kind, idx, oid)
            row_ptr = C.addressof(row_buf)
        else:
            row_buf, row_ptr = None, 0

        shown_cap = _check_len("out_shown", exp_n + sel_n)
        sup_cap = _check_len("out_suppressed", sup_n)
        ret_cap = _check_len("out_retained_grips", grip_n)
        cls_cap = _check_len("out_row_classes", row_n)
        _keep = (prev_buf, sel_buf, exp_buf, sup_buf, grip_buf, row_buf)

        for _ in range(2):
            out_shown = (C.c_uint64 * shown_cap)() if shown_cap else None
            out_sup = (C.c_uint64 * sup_cap)() if sup_cap else None
            out_ret = (_GripKey * ret_cap)() if ret_cap else None
            out_cls = (C.c_uint8 * cls_cap)() if cls_cap else None
            req = _Request(
                revision=self._rev,
                pane=pane_id or 0,
                print_pane=print_pane_id or 0,
                flags=flags,
                reserved=0,
                prev_selection_ptr=prev_ptr, prev_selection_len=prev_n,
                selection_ptr=sel_ptr, selection_len=sel_n,
                explicit_ptr=exp_ptr, explicit_len=exp_n,
                suppressed_ptr=sup_ptr, suppressed_len=sup_n,
                selected_grips_ptr=grip_ptr, selected_grips_len=grip_n,
                rows_ptr=row_ptr, rows_len=row_n,
                out_shown_ptr=C.addressof(out_shown) if out_shown is not None else 0,
                out_shown_cap=shown_cap,
                out_suppressed_ptr=C.addressof(out_sup) if out_sup is not None else 0,
                out_suppressed_cap=sup_cap,
                out_retained_grips_ptr=C.addressof(out_ret) if out_ret is not None else 0,
                out_retained_grips_cap=ret_cap,
                out_row_classes_ptr=C.addressof(out_cls) if out_cls is not None else 0,
                out_row_classes_cap=cls_cap,
            )
            reply = _Reply()
            st = int(self._lib.narwhal_ui_grip_visibility_update(
                C.c_uint64(self._handle), C.byref(req), C.sizeof(_Request),
                C.byref(reply), C.sizeof(_Reply),
            ))
            if st == STATUS_OK:
                shown_out = [int(out_shown[i]) for i in range(int(reply.shown_len))] if out_shown else []
                sup_out = [int(out_sup[i]) for i in range(int(reply.suppressed_len))] if out_sup else []
                ret_out = [
                    (int(out_ret[i].object_id), int(out_ret[i].grip_index))
                    for i in range(int(reply.retained_grips_len))
                ] if out_ret else []
                cls_out = bytes(out_cls[: int(reply.row_classes_len)]) if out_cls else b""
                return shown_out, sup_out, ret_out, bool(reply.print_pane_suppressed), cls_out
            if st == STATUS_ERR_SHORT:
                shown_cap = _check_len("out_shown", int(reply.shown_len))
                sup_cap = _check_len("out_suppressed", int(reply.suppressed_len))
                ret_cap = _check_len("out_retained_grips", int(reply.retained_grips_len))
                cls_cap = _check_len("out_row_classes", int(reply.row_classes_len))
                continue
            raise GripVisibilityNativeError(f"grip_visibility_update failed (status={st})")
        raise GripVisibilityNativeError("grip_visibility_update exceeded sizing retries")

    def effective_points_on(self, selected, explicit, suppressed, prev_selection):
        self._ensure_open()
        sel_keys = list(selected)
        exp_keys = list(explicit)
        sup_in_keys = list(suppressed)
        prev_keys = None if prev_selection is None else list(prev_selection)
        try:
            sel_ids = [self._obj_ids.id_for(k) for k in sel_keys]
            exp_ids = [self._obj_ids.id_for(k) for k in exp_keys]
            sup_ids = [self._obj_ids.id_for(k) for k in sup_in_keys]
            prev_ids = None if prev_keys is None else [self._obj_ids.id_for(k) for k in prev_keys]
            shown_ids, out_sup_ids, _ret, _pp, _cls = self._run(
                selection_ids=sel_ids, explicit_ids=exp_ids, suppressed_ids=sup_ids,
                selected_grips=[], rows=[], prev_selection_ids=prev_ids,
            )
            shown_keys = {self._obj_ids.key_for(i) for i in shown_ids}
            out_sup_keys = {self._obj_ids.key_for(i) for i in out_sup_ids}
            self._live_obj_keys = set(sel_keys) | out_sup_keys
            return shown_keys, out_sup_keys
        finally:
            self._obj_ids.retain(self._live_obj_keys)
            self._pane_ids.retain(())

    def prune_selected_grips(self, showing, selected_grips):
        self._ensure_open()
        try:
            exp_ids = [self._obj_ids.id_for(k) for k in showing]
            grip_ids = [(self._obj_ids.id_for(name), int(idx)) for name, idx in selected_grips]
            _shown, _sup, ret_ids, _pp, _cls = self._run(
                selection_ids=[], explicit_ids=exp_ids, suppressed_ids=[],
                selected_grips=grip_ids, rows=[],
            )
            retained = {(self._obj_ids.key_for(oid), idx) for oid, idx in ret_ids}
            self._live_obj_keys.clear()
            return retained
        finally:
            self._obj_ids.retain(self._live_obj_keys)
            self._pane_ids.retain(())

    def is_print_pane_suppressed(self, pane, print_pane) -> bool:
        self._ensure_open()
        try:
            pane_id = self._pane_ids.id_for(pane) if pane is not None else None
            pp_id = self._pane_ids.id_for(print_pane) if print_pane is not None else None
            _shown, _sup, _ret, suppressed, _cls = self._run(
                selection_ids=[], explicit_ids=[], suppressed_ids=[],
                selected_grips=[], rows=[], pane_id=pane_id, print_pane_id=pp_id,
            )
            self._live_obj_keys.clear()
            return suppressed
        finally:
            self._obj_ids.retain(self._live_obj_keys)
            self._pane_ids.retain(())

    def classify_marker_rows(self, doc_pts, cp_rows, selected_cps, ride_fn, pane=None, print_pane=None):
        self._ensure_open()
        n_doc = _check_len("doc_pts", len(doc_pts))
        n_cp = _check_len("cp_rows", len(cp_rows))
        _check_len("rows", n_doc + n_cp)
        try:
            shown_names = {name for name, _idx, _world in cp_rows}
            exp_ids = [self._obj_ids.id_for(name) for name in shown_names]
            grip_ids = [(self._obj_ids.id_for(name), int(idx)) for name, idx in selected_cps]
            row_inputs = [(ROW_DOCUMENT_POINT, 0, 0)] * n_doc
            for name, idx, _world in cp_rows:
                row_inputs.append((ROW_CONTROL_POINT, int(idx), self._obj_ids.id_for(name)))
            pane_id = self._pane_ids.id_for(pane) if pane is not None else None
            pp_id = self._pane_ids.id_for(print_pane) if print_pane is not None else None
            _shown, _sup, _ret, pp_sup, classes = self._run(
                selection_ids=[], explicit_ids=exp_ids, suppressed_ids=[],
                selected_grips=grip_ids, rows=row_inputs, pane_id=pane_id, print_pane_id=pp_id,
            )
            self._live_obj_keys.clear()
            if pp_sup:
                return [], [], []
            doc_out, plain, active = [], [], []
            for i, (_name, world) in enumerate(doc_pts):
                if classes[i] == CLASS_DEFAULT_POINT:
                    doc_out.append(world)
            for j, (name, _idx, world) in enumerate(cp_rows):
                cls = classes[n_doc + j]
                if cls == CLASS_ACTIVE_CONTROL_POINT:
                    active.append(ride_fn(name, world))
                elif cls == CLASS_CONTROL_POINT:
                    plain.append(ride_fn(name, world))
            return doc_out, plain, active
        finally:
            self._obj_ids.retain(self._live_obj_keys)
            self._pane_ids.retain(())


def default_model() -> GripVisibilityNative:
    global _default_model, _default_epoch, _default_obj_next, _default_pane_next
    if _default_model is not None and not _default_model._handle:
        _default_obj_next = max(_default_obj_next, _default_model._obj_ids.next_id)
        _default_pane_next = max(_default_pane_next, _default_model._pane_ids.next_id)
        _default_model = None
    if _default_model is None:
        _default_epoch += 1
        _default_model = GripVisibilityNative(
            obj_next=_default_obj_next,
            pane_next=_default_pane_next,
            epoch=_default_epoch,
        )
    return _default_model


def reset_default_model() -> None:
    """Close and release the singleton adapter and clear its ID transport tables."""
    global _default_model, _default_obj_next, _default_pane_next
    model = _default_model
    _default_model = None
    if model is not None:
        _default_obj_next = max(_default_obj_next, model._obj_ids.next_id)
        _default_pane_next = max(_default_pane_next, model._pane_ids.next_id)
        model.close()


def effective_points_on(selected, explicit, suppressed, prev_selection):
    return default_model().effective_points_on(selected, explicit, suppressed, prev_selection)


def prune_selected_grips(showing, selected_grips):
    return default_model().prune_selected_grips(showing, selected_grips)


def is_print_pane_suppressed(pane, print_pane) -> bool:
    return default_model().is_print_pane_suppressed(pane, print_pane)


def classify_marker_rows(doc_pts, cp_rows, selected_cps, ride_fn, pane=None, print_pane=None):
    return default_model().classify_marker_rows(
        doc_pts, cp_rows, selected_cps, ride_fn, pane=pane, print_pane=print_pane,
    )
