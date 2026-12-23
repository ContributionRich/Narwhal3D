"""Exact curve inputs shared by rail and section prompts (OURS reference protocol).

Legacy references are an object-name string, ``('segment', owner, zero_based_index)``,
or ``('edge', owner, one_based_topology_id)``. Sweep1 individual mouse picks use
``WholeCurvePick``: captured document/UUID/content identity, never a later name lookup.
All references resolve afresh; none contains display geometry.

Python is deliberately only rhino3dm/OCCT interop here: `native/pure_core/src/curve_input.rs`
decides which references, picks and pick orders are accepted, and construction and curve
math stay in the existing bridge/kernel. No display samples become inputs.
Bridge imports are late so command registration can import this module safely.
"""
from __future__ import annotations

from dataclasses import dataclass, field

import rhino3dm as r3

from . import native_pure


@dataclass(frozen=True)
class WholeCurvePick:
    """Accepted UI pick identity/content, not a name lookup or persistent token."""
    object_id: str
    fingerprint: str
    label: str = field(compare=False)
    document: object = field(compare=False, repr=False)

    def __str__(self):
        return self.label


def display_object_id(model, display_name):
    """Resolve the existing UUID->display binding, never the first matching name."""
    ids = [oid for oid, name in model._blender_names.items() if name == display_name]
    if len(ids) != 1 or model.file.Objects.FindId(ids[0]) is None:
        raise CurveInputError("picked display has no unique current document UUID")
    return ids[0]


def capture_display_pick(model, display_name):
    from . import bridge

    oid = display_object_id(model, display_name)
    owner = model.file.Objects.FindId(oid)
    return WholeCurvePick(oid, bridge._freeform_source_hash(owner.Geometry),
                          owner.Attributes.Name or display_name, model.file)


def selection_stamp(model):
    """Reuse existing selection-state replacement identity as a mutation stamp.

    This service does NOT contain chronology. Holding its actual list (not id(list))
    detects even a same-membership select_by_names/SelPrev reapplication without
    modifying selection machinery or allowing pointer reuse after garbage collection.
    """
    from . import selection_state

    return selection_state.selection_stamp(model)


class PickSequence:
    """Command-local accepted individual picks; no selection engine or set sorting."""
    def __init__(self):
        self.picks = []
        self.stamp = None
        self.error = None

    def invalidate(self, reason):
        self.error = reason

    def observe(self, pick, selected_ids, stamp, action, batch=False, previous_stamp=None):
        code, order = native_pure.curve_input_observe(
            [p.object_id for p in self.picks], selected_ids, pick and pick.object_id, action, batch,
            bool(self.error), self.stamp is not None and self.stamp is not previous_stamp)
        self.picks = [[*self.picks, pick][i] for i in order]
        self.error = f"whole-object selection order is ambiguous; {_ORDER[code]}" if code else None
        if not code:
            self.stamp = stamp

    def accepted(self, selected_ids, stamp):
        code = native_pure.curve_input_order(
            [p.object_id for p in self.picks], selected_ids, bool(self.error), self.stamp is not stamp)
        if code:
            raise CurveInputError(
                self.error or f"whole-object selection order is ambiguous; {_ORDER[code]}")
        return list(self.picks)


#: Why `curve_input.rs` refused an order; code 5 is an earlier refusal, whose own text stands.
_ORDER = {1: "use individual picks or typed names",
          2: "selection was replaced or restored",
          3: "selection contains unaccepted inputs",
          4: "selection is not an individual-pick sequence"}
_STALE = {1: "stale picked document", 2: "stale picked source UUID is missing",
          3: "stale picked source geometry changed"}


class CurveInputError(ValueError):
    """An invalid or unavailable curve input, with a user-facing explanation."""


def _checked(form, kind, owner, index):
    """Raise the named refusal of a malformed reference; Rust decides, this only words it."""
    code = native_pure.curve_input_reference(form, kind, owner, index)
    if code == 1:
        raise CurveInputError("curve input needs a non-empty object name")
    if code == 2:
        raise CurveInputError(f"{kind!r} selection is not a curve segment or BRep edge" if form == 2
                              else f"unknown curve input kind {kind!r}; expected segment or edge")
    if code == 3:
        raise CurveInputError("curve input owner must be a non-empty object name")
    if code:
        kind = kind.lower()
        raise CurveInputError(f"{kind} of {owner}: index {index!r} must be an integer >= "
                              f"{0 if kind == 'segment' else 1}")


def _validated(ref):
    if isinstance(ref, WholeCurvePick):
        return ref
    if isinstance(ref, str):
        _checked(0, None, ref, None)
        return ref
    if not isinstance(ref, tuple) or len(ref) != 3:
        raise CurveInputError(
            "curve input must be a name, ('segment', owner, index), or ('edge', owner, id)")
    _checked(1, *ref)
    return ref


def reference_from_selection(triple):
    """Convert a UI ``(owner, 'Segment'|'Edge', index)`` pick into a reference.

    >>> reference_from_selection(('Joined1', 'Segment', 0))
    ('segment', 'Joined1', 0)
    >>> reference_from_selection(('Cone1', 'Edge', 3))
    ('edge', 'Cone1', 3)

    Kind, owner and index type/lower bound are checked here; only ``resolve`` can
    check the index against current document topology. Edge IDs are NOT offsets.
    """
    if not isinstance(triple, (tuple, list)) or len(triple) != 3:
        raise CurveInputError("curve selection must be (owner, 'Segment' or 'Edge', index)")
    owner, kind, index = triple
    _checked(2, kind, owner, index)
    return kind.lower(), owner, index


def owner_name(ref):
    """Return the document owner, NOT permission to delete it.

    ``owner_name(('segment', 'Joined1', 0)) == 'Joined1'``. For DeleteInput,
    protect the owners of ALL component references, even if the same owner also
    appears as a whole-object input. Only whole-object string references whose
    names are not protected may be deleted. Resolving never deletes anything.
    """
    ref = _validated(ref)
    return ref.label if isinstance(ref, WholeCurvePick) else ref if isinstance(ref, str) else ref[1]


def humanlabel(ref):
    """Diagnostic label, retaining the stored index (segments are zero-based).

    ``humanlabel(('edge', 'Cone1', 3)) == 'edge 3 of Cone1'``.
    """
    ref = _validated(ref)
    return ref.label if isinstance(ref, WholeCurvePick) else ref if isinstance(ref, str) else f"{ref[0]} {ref[2]} of {ref[1]}"


def _detached(curve):
    if not isinstance(curve, r3.Curve):
        raise CurveInputError("input is not a curve")
    result = curve.Duplicate()
    if not isinstance(result, r3.Curve) or not result.IsValid:
        raise CurveInputError("could not duplicate a valid exact curve")
    return result


def _segment(geom, index):
    from . import bridge

    if isinstance(geom, r3.PolyCurve):
        kind, count, vertices = 1, geom.SegmentCount, None
    else:
        kind = 2 if isinstance(geom, r3.PolylineCurve) else 3 if isinstance(geom, r3.NurbsCurve) else 0
        vertices = bridge._polyline_vertices(geom) if kind else None
        count = len(vertices or ())
    code, ends = native_pure.curve_input_segment(
        kind, geom.Degree if kind == 3 else 0, count, vertices, index)
    if code == 1:
        raise CurveInputError("Segment requires a polycurve, polyline, or degree-1 NURBS curve")
    if code == 2:
        raise CurveInputError("exact polyline vertices are unavailable")
    if code == 3:
        count = count if kind == 1 else max(0, count - 1)
        raise CurveInputError(f"segment index {index} out of range; {count} segments")
    if code:
        raise CurveInputError(f"segment index {index} is zero-length")
    return _detached(geom.SegmentCurve(index) if ends is None else
                     r3.LineCurve(r3.Point3d(*ends[0]), r3.Point3d(*ends[1])))


def _edge(geom, index):
    from . import bridge, kernel

    has_edges = isinstance(geom, (r3.Brep, r3.Extrusion, r3.Surface))
    code, proxy = native_pure.curve_input_edge_owner(
        has_edges, has_edges and bool(kernel.master_key_of(geom)),
        kernel.representation_of(geom) if has_edges else None)
    if code:
        raise CurveInputError("Edge requires a surface or BRep, not a whole curve or mesh")
    if proxy:
        # MEASURED bridge._subobject_source can return 'brep' for a stranded
        # master proxy. Ask BEFORE subobject_parts can traverse its facets.
        source, topology = bridge._subobject_source(geom)
        code = native_pure.curve_input_edge_source(True, source, topology is not None)
    if not code:
        # Hit-test polylines are NEVER inputs: only the ids and the source are read.
        parts = bridge.subobject_parts(geom) or {"edges": (), "source": None}
        code = native_pure.curve_input_edge(
            proxy, parts["source"], [edge_id for edge_id, _ in parts["edges"]], index)
    if code == 3:
        raise CurveInputError(f"edge id {index} is unavailable in the current topology")
    if code:
        raise CurveInputError("analytic edge source is unavailable; refusing display proxy edges")
    return _detached(bridge.extract_subobject(geom, "edge", index))


def resolve(ctx, ref):
    """Return a detached exact ``r3.Curve`` from ``ctx.geom_by_name(owner)``.

    Examples: ``resolve(ctx, 'Rail1')``,
    ``resolve(ctx, ('segment', 'Joined1', 0))``,
    ``resolve(ctx, ('edge', 'Cone1', 3))``.

    No parent mutation, tessellation, fitting, or parent solid recipe copying.
    Producers should serialize the RESULT with ``bridge.curve_recipe(curve)``
    and nest that curve dict in their own recipe tree, not serialize its owner.
    Unknown names, wrong kinds, stale/out-of-range indices and unavailable exact
    sources raise ``CurveInputError`` (a ``ValueError``) with the input label.
    Names/indices cannot detect a topology edit that reuses the same valid ID.
    """
    ref = _validated(ref)
    label = humanlabel(ref)
    try:
        if isinstance(ref, WholeCurvePick):
            from . import bridge
            same = ctx.model.file is ref.document
            owner = ctx.model.file.Objects.FindId(ref.object_id) if same else None
            current = None if owner is None else bridge._freeform_source_hash(owner.Geometry)
            code = native_pure.curve_input_pick(same, current, ref.fingerprint)
            if code:
                raise CurveInputError(_STALE[code])
            return _detached(owner.Geometry)
        geom = ctx.geom_by_name(owner_name(ref))
        if geom is None:
            raise CurveInputError("owner no longer exists")
        if isinstance(ref, str):
            return _detached(geom)
        kind, _, index = ref
        return _segment(geom, index) if kind == "segment" else _edge(geom, index)
    except native_pure.NativeCurveInputError:
        raise  # a missing library is not a bad curve; callers must not skip it as one
    except Exception as exc:
        raise CurveInputError(f"{label}: {exc}") from exc


@dataclass(frozen=True)
class SubCurveSelection:
    """Detached exact sub-curve produced by the shared ``SubCrv`` input step."""

    source_id: str | None
    source_name: str
    t0: float
    t1: float
    intervals: tuple[tuple[float, float], ...]
    wrapped: bool
    curve: object = field(repr=False)
    start_point: tuple[float, float, float]
    end_point: tuple[float, float, float]


def project_point_to_curve(curve, point, tolerance=None):
    """Return ``(t, point_on_curve, distance)`` via the native-backed closest-point search."""
    if not isinstance(curve, r3.Curve):
        raise CurveInputError("SubCrv: selected object is not a curve")
    from . import nearest

    try:
        cp = nearest.closest_point_on_curve(curve, point, tolerance=tolerance)
    except Exception as exc:
        raise CurveInputError(f"SubCrv: could not project point onto curve: {exc}") from exc
    return float(cp.t), tuple(float(c) for c in cp.point), float(cp.distance)


def _trim_intervals(curve, wrapped, intervals, source_id, source_name):
    pieces = []
    for a, b in intervals:
        piece = curve.Trim(float(a), float(b))
        if not isinstance(piece, r3.Curve) or not piece.IsValid:
            raise CurveInputError(f"SubCrv: could not extract exact sub-curve on [{a:g}, {b:g}]")
        pieces.append(_detached(piece))
    if len(pieces) == 1:
        trimmed = pieces[0]
    else:
        trimmed = r3.PolyCurve()
        for piece in pieces:
            if not trimmed.Append(piece):
                raise CurveInputError("SubCrv: could not join wrapped sub-curve segments")
        if not trimmed.IsValid:
            raise CurveInputError("SubCrv: wrapped sub-curve is invalid")
    sp, ep = trimmed.PointAtStart, trimmed.PointAtEnd
    return SubCurveSelection(
        source_id=source_id,
        source_name=str(source_name or ""),
        t0=float(intervals[0][0]),
        t1=float(intervals[-1][1]),
        intervals=tuple((float(a), float(b)) for a, b in intervals),
        wrapped=bool(wrapped),
        curve=trimmed,
        start_point=(float(sp.X), float(sp.Y), float(sp.Z)),
        end_point=(float(ep.X), float(ep.Y), float(ep.Z)),
    )


def trim_subcurve(curve, t0, t1, *, closed=None, mode=0, side_t=0.0, source_id=None, source_name=""):
    """Return a detached exact ``SubCurveSelection`` planned in Rust and trimmed via ``rhino3dm``."""
    if not isinstance(curve, r3.Curve):
        raise CurveInputError("SubCrv: selected object is not a curve")
    from . import native_subcrv

    try:
        wrapped, intervals = native_subcrv.plan_curve_record(
            curve, t0, t1, closed=closed, mode=mode, side_t=side_t,
        )
    except native_subcrv.SubCrvInputError as exc:
        raise CurveInputError(str(exc)) from exc
    return _trim_intervals(curve, wrapped, intervals, source_id, source_name)


def extract_subcurve_from_points(
    curve, start_point, end_point, *, tolerance=None, closed=None, mode=0, side_t=0.0,
    source_id=None, source_name="",
):
    """Project ``start_point`` and ``end_point`` and plan intervals in Rust; trim via ``rhino3dm``."""
    if not isinstance(curve, r3.Curve):
        raise CurveInputError("SubCrv: selected object is not a curve")
    from . import native_subcrv

    try:
        wrapped, intervals = native_subcrv.plan_curve_record_points(
            curve, start_point, end_point, closed=closed, mode=mode, side_t=side_t,
        )
    except native_subcrv.SubCrvInputError as exc:
        raise CurveInputError(str(exc)) from exc
    return _trim_intervals(curve, wrapped, intervals, source_id, source_name)


def sample_subcurve_preview(curve, t0, t1, *, samples=48, closed=None, mode=0, side_t=0.0):
    """Display-only polyline samples for a live ``SubCrv`` span, planned and evaluated in Rust."""
    if not isinstance(curve, r3.Curve):
        return []
    from . import native_subcrv

    try:
        return native_subcrv.sample_curve_preview(
            curve, t0, t1, samples=samples, closed=closed, mode=mode, side_t=side_t,
        )
    except (native_subcrv.SubCrvInputError, native_subcrv.NativeSubCrvError):
        return []
