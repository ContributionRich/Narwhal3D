"""Thin fail-closed ctypes bridge to `narwhal_ui_core` sweep marker ABI 1 (#828).

Rust owns all direction normalization, arrow/rect/label geometry, revisioned
snapshot storage, and closed-circle hit classification. Python owns only ctypes
marshaling, bounds checks, and handle lifetime cleanup. Missing native libraries
or ABI mismatches fail closed with no Python fallback.
"""
from __future__ import annotations

import ctypes as C
import hashlib
import weakref
from typing import NamedTuple

from . import native_abi as A

ABI_VERSION = 1
MAX_GUIDES = 65_536
MAX_LABELS_BYTES = 4 * 1024 * 1024
MAX_LINE_VERTICES = MAX_GUIDES * 6
_U64_MAX = A.U64_MAX

GUIDE_FLAG_ANCHOR_VALID = 1 << 0
GUIDE_FLAG_TIP_VALID = 1 << 1
ITEM_FLAG_HAS_DIRECTION = 1 << 0

MOD_SHIFT = 1 << 0
MOD_CTRL = 1 << 1

HIT_NONE = 0
HIT_ONE = 1
HIT_OVERLAP = 2
HIT_MODIFIER_REFUSAL = 3

STATUS_OK = 0
STATUS_ERR_ARG = 1
STATUS_ERR_STALE = 2
STATUS_ERR_BOUND = 3
STATUS_ERR_POISON = 4
STATUS_ERR_SHORT = 5


class SweepMarkerNativeError(RuntimeError):
    """Raised when the native sweep-marker ABI is unavailable or rejects a call."""


class StaleSweepMarkerSnapshotError(SweepMarkerNativeError):
    """Raised when hit-testing against a stale or mismatched snapshot revision."""


_ns = globals()
SweepMarkerRequest = A.struct("SweepMarkerRequest", "scale:f64 pane_id command_id guides_revision view_revision:u64")
SweepMarkerGuideInput = A.struct(
    "SweepMarkerGuideInput", "anchor_x anchor_y tip_x tip_y:f64 label_off label_len flags reserved:u32", _ns)
SweepMarkerReply = A.struct("SweepMarkerReply", "revision marker_count line_vertex_count labels_byte_len:u64", _ns)
SweepMarkerDrawItem = A.struct(
    "SweepMarkerDrawItem", "index:u64 x y dx dy:f64 rect:f64[4] text_x text_y text_size hit_radius:f64 "
    "label_off label_len flags reserved:u32", _ns)
SweepMarkerHitRequest = A.struct(
    "SweepMarkerHitRequest", "snapshot_revision pane_id command_id guides_revision view_revision:u64 "
    "pointer_x pointer_y:f64 modifiers reserved:u32", _ns)
SweepMarkerHitReply = A.struct("SweepMarkerHitReply", "kind reserved:u32 index:u64", _ns)


class SweepMarkerView(NamedTuple):
    index: int
    x: float
    y: float
    dx: float
    dy: float
    rect: tuple[float, float, float, float]
    text_x: float
    text_y: float
    text_size: float
    hit_radius: float
    label: str


class SweepMarkerSnapshot(NamedTuple):
    revision: int
    markers: tuple[SweepMarkerView, ...]
    lines: tuple[tuple[float, float], ...]

    def direction_tuples(self) -> list[tuple[int, float, float, float, float, str]]:
        return [(m.index, m.x, m.y, m.dx, m.dy, m.label) for m in self.markers]


def _check_u64(value: int, name: str) -> int:
    return A.u64(value, name)


def _check_count(value: int, limit: int, name: str) -> int:
    return A.bounded(value, limit, name)


def _check_finite(value: float, name: str) -> float:
    return A.finite(value, name)


def stable_id(value: object) -> int:
    """Deterministic 64-bit unsigned identifier for revision/context keys."""
    if type(value) is int and 0 <= value <= _U64_MAX:
        return value
    digest = hashlib.blake2b(repr(value).encode("utf-8"), digest_size=8).digest()
    return int.from_bytes(digest, "little")


_binding = A.Binding(
    SweepMarkerNativeError, A.ui_core,
    {
        "narwhal_ui_sweep_marker_create": "u32: *u64",
        "narwhal_ui_sweep_marker_destroy": "u32: u64",
        "narwhal_ui_sweep_marker_snapshot": "u32: u64 *SweepMarkerRequest usize *SweepMarkerGuideInput "
        "usize *u8 usize *SweepMarkerReply usize *SweepMarkerDrawItem usize *f64 usize *u8 usize",
        "narwhal_ui_sweep_marker_hit": "u32: u64 *SweepMarkerHitRequest usize *SweepMarkerHitReply usize",
    },
    abi=(("narwhal_ui_sweep_marker_abi", ABI_VERSION),), ns=_ns,
    unavailable="narwhal_ui_core unavailable: {exc}",
    missing="missing sweep marker exports: {exc}",
    mismatch="sweep marker ABI mismatch: expected {want}, got {got}",
)
_library = _binding


def _destroy_handle(lib, handle: int) -> None:
    if handle:
        lib.narwhal_ui_sweep_marker_destroy(C.c_uint64(handle))


class SweepMarkerSession:
    """Owns one revisioned Rust sweep-marker snapshot handle."""

    def __init__(self) -> None:
        self._lib = _library()
        out_handle = C.c_uint64(0)
        status = self._lib.narwhal_ui_sweep_marker_create(C.byref(out_handle))
        if status != STATUS_OK or not out_handle.value:
            raise SweepMarkerNativeError(f"narwhal_ui_sweep_marker_create failed: status={status}")
        self._handle = int(out_handle.value)
        self._finalizer = weakref.finalize(self, _destroy_handle, self._lib, self._handle)

    def close(self) -> None:
        if self._finalizer.alive:
            self._finalizer()
        self._handle = 0

    def snapshot(
        self,
        projected_guides,
        scale: float,
        pane_id: int,
        command_id: int,
        guides_revision: int,
        view_revision: int,
    ) -> SweepMarkerSnapshot:
        scale_f = _check_finite(scale, "scale")
        if scale_f <= 0.0:
            raise ValueError("scale must be positive")
        pane_u = _check_u64(pane_id, "pane_id")
        cmd_u = _check_u64(command_id, "command_id")
        guides_rev_u = _check_u64(guides_revision, "guides_revision")
        view_rev_u = _check_u64(view_revision, "view_revision")

        items = list(projected_guides)
        count = _check_count(len(items), MAX_GUIDES, "guide_count")

        req = SweepMarkerRequest(scale_f, pane_u, cmd_u, guides_rev_u, view_rev_u)
        reply = SweepMarkerReply()

        if count == 0:
            status = self._lib.narwhal_ui_sweep_marker_snapshot(
                C.c_uint64(self._handle),
                C.byref(req), C.c_size_t(C.sizeof(req)),
                None, C.c_size_t(0),
                None, C.c_size_t(0),
                C.byref(reply), C.c_size_t(C.sizeof(reply)),
                None, C.c_size_t(0),
                None, C.c_size_t(0),
                None, C.c_size_t(0),
            )
            if status != STATUS_OK:
                raise SweepMarkerNativeError(f"sweep marker empty snapshot failed: status={status}")
            return SweepMarkerSnapshot(0, (), ())

        in_guides = (SweepMarkerGuideInput * count)()
        label_chunks = bytearray()
        for idx, (anchor, tip, label) in enumerate(items):
            if not isinstance(label, str):
                raise ValueError("guide label must be str")
            encoded = label.encode("utf-8")
            off = len(label_chunks)
            if off + len(encoded) > MAX_LABELS_BYTES:
                raise ValueError("total label bytes exceed MAX_LABELS_BYTES")
            label_chunks.extend(encoded)
            flags = 0
            ax = ay = tx = ty = 0.0
            if anchor is not None:
                ax = _check_finite(anchor[0], "anchor_x")
                ay = _check_finite(anchor[1], "anchor_y")
                flags |= GUIDE_FLAG_ANCHOR_VALID
            if tip is not None:
                tx = _check_finite(tip[0], "tip_x")
                ty = _check_finite(tip[1], "tip_y")
                flags |= GUIDE_FLAG_TIP_VALID
            in_guides[idx] = SweepMarkerGuideInput(
                ax, ay, tx, ty, off, len(encoded), flags, 0
            )

        in_labels_len = len(label_chunks)
        in_labels_arr = (C.c_uint8 * in_labels_len).from_buffer(label_chunks) if in_labels_len else None

        marker_cap = _check_count(count, MAX_GUIDES, "marker_capacity")
        line_cap = _check_count(count * 6, MAX_LINE_VERTICES, "line_vertex_capacity")
        out_labels_cap = _check_count(in_labels_len, MAX_LABELS_BYTES, "out_labels_capacity")

        out_markers = (SweepMarkerDrawItem * marker_cap)() if marker_cap else None
        out_lines = (C.c_double * (line_cap * 2))() if line_cap else None
        out_labels = (C.c_uint8 * out_labels_cap)() if out_labels_cap else None

        status = self._lib.narwhal_ui_sweep_marker_snapshot(
            C.c_uint64(self._handle),
            C.byref(req), C.c_size_t(C.sizeof(req)),
            in_guides, C.c_size_t(count),
            in_labels_arr, C.c_size_t(in_labels_len),
            C.byref(reply), C.c_size_t(C.sizeof(reply)),
            out_markers, C.c_size_t(marker_cap),
            out_lines, C.c_size_t(line_cap),
            out_labels, C.c_size_t(out_labels_cap),
        )
        if status != STATUS_OK:
            raise SweepMarkerNativeError(f"narwhal_ui_sweep_marker_snapshot failed: status={status}")

        m_count = _check_count(int(reply.marker_count), marker_cap, "reply.marker_count")
        v_count = _check_count(int(reply.line_vertex_count), line_cap, "reply.line_vertex_count")
        l_len = _check_count(int(reply.labels_byte_len), out_labels_cap, "reply.labels_byte_len")

        raw_out_labels = bytes(out_labels[:l_len]) if l_len else b""
        markers = []
        for i in range(m_count):
            it = out_markers[i]
            lo = int(it.label_off)
            ll = int(it.label_len)
            label_text = raw_out_labels[lo:lo + ll].decode("utf-8")
            markers.append(
                SweepMarkerView(
                    index=int(it.index),
                    x=float(it.x),
                    y=float(it.y),
                    dx=float(it.dx),
                    dy=float(it.dy),
                    rect=(float(it.rect[0]), float(it.rect[1]), float(it.rect[2]), float(it.rect[3])),
                    text_x=float(it.text_x),
                    text_y=float(it.text_y),
                    text_size=float(it.text_size),
                    hit_radius=float(it.hit_radius),
                    label=label_text,
                )
            )
        lines = tuple((float(out_lines[i * 2]), float(out_lines[i * 2 + 1])) for i in range(v_count))
        return SweepMarkerSnapshot(int(reply.revision), tuple(markers), lines)

    def hit(
        self,
        snapshot_revision: int,
        pane_id: int,
        command_id: int,
        guides_revision: int,
        view_revision: int,
        pointer_x: float,
        pointer_y: float,
        *,
        shift: bool = False,
        ctrl: bool = False,
    ) -> tuple[int, int]:
        rev_u = _check_u64(snapshot_revision, "snapshot_revision")
        pane_u = _check_u64(pane_id, "pane_id")
        cmd_u = _check_u64(command_id, "command_id")
        guides_rev_u = _check_u64(guides_revision, "guides_revision")
        view_rev_u = _check_u64(view_revision, "view_revision")
        px = _check_finite(pointer_x, "pointer_x")
        py = _check_finite(pointer_y, "pointer_y")
        mods = (MOD_SHIFT if shift else 0) | (MOD_CTRL if ctrl else 0)

        req = SweepMarkerHitRequest(rev_u, pane_u, cmd_u, guides_rev_u, view_rev_u, px, py, mods, 0)
        reply = SweepMarkerHitReply()
        status = self._lib.narwhal_ui_sweep_marker_hit(
            C.c_uint64(self._handle),
            C.byref(req), C.c_size_t(C.sizeof(req)),
            C.byref(reply), C.c_size_t(C.sizeof(reply)),
        )
        if status == STATUS_ERR_STALE:
            raise StaleSweepMarkerSnapshotError("sweep marker snapshot is stale or mismatched")
        if status != STATUS_OK:
            raise SweepMarkerNativeError(f"narwhal_ui_sweep_marker_hit failed: status={status}")
        return int(reply.kind), int(reply.index)


def direction_markers(projected_guides, scale: float = 1.0) -> list[tuple[int, float, float, float, float, str]]:
    """Compute projected direction markers through the native Rust producer."""
    session = SweepMarkerSession()
    try:
        return session.snapshot(projected_guides, scale, 0, 0, 0, 0).direction_tuples()
    finally:
        session.close()
