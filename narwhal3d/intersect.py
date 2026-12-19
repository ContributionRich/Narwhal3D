"""Curve/curve intersection for rhino3dm curves (pure: rhino3dm only, no bpy).

rhino3dm ships only analytic primitive intersections
(`Intersection.LineLine/LineCircle/...`); there is nothing for a general
curve/curve intersection, which `Trim`, `Split`, `Fillet`, `CurveBoolean`,
`Extend` and intersection-`Divide` all need.

ALGORITHM -- recursive bounding-box subdivision, run in Rust (`native_intersect`,
native/pure_core/src/curvex.rs) with openNURBS's own Split, bounding box and evaluation
ported for each curve class, bit for bit:

* A NURBS curve lies inside the bounding box of its control polygon (convex-hull
  property), and `GetBoundingBox` returns exactly that, so two spans whose boxes
  (inflated by `tol`) do not overlap cannot intersect and are pruned.
* Otherwise each still-curved span is halved with `Split` (exact, and it preserves the
  original parameterisation, so a sub-curve's parameter is a parameter on the input).
* A near-linear span pair is the base case: `Intersection.LineLine` on the two chords
  (the closest approach of the two segments when the chords are parallel), then Newton
  steps on the true sub-curves refine the hit. A depth limit stops the recursion at a
  tangency, where the boxes overlap to arbitrary depth.
* A pair Rust does not intersect (a `BrepEdge`, an invalid curve) is refused by name
  (`native_intersect.CurveIntersectRefused`, a ValueError); nothing answers in its place.

ACCURACY: transversal crossings are
refined by Newton to <= 1e-12 (two lines match `Intersection.LineLine` to machine
precision; two circles match the analytic answer to ~1e-12). A tangency is only
located to the span size at the depth limit (~1e-9 in parameter here), because
Newton's Jacobian is singular there; the module reports it, it is not exact.

CASES, none silently wrong:
* no intersection -> `[]` (never None, never an exception)
* tangential contact -> one result (depth limit)
* overlapping / collinear / identical curves -> ONE result flagged `overlap`
  carrying the parameter INTERVAL on each curve, never an arbitrary point from an
  infinite set. Short overlaps (below the sampling resolution) may instead be
  reported as a point -- documented limitation.
* shared endpoints / a crossing on a span boundary -> exactly one result (deduped)
* self-intersection (`a is b`) -> REFUSED with ValueError (not supported)
"""

import rhino3dm as r3


def _nearest():
    """The exact closest-point module (`nearest`, backed by the required native core).

    There is no sampled stand-in: a curve the exact solver refuses raises by name."""
    try:
        from . import nearest as _n
    except ImportError:          # loaded standalone (tests / probes)
        import nearest as _n
    return _n

# A single result. For a point hit `overlap` is False and the *_end fields are
# None. For an overlap, `overlap` is True, (t_a, t_a_end) and (t_b, t_b_end) are
# the coincident parameter intervals, and `point` is the interval's start.
class CurveX:
    __slots__ = ("point", "t_a", "t_b", "overlap", "t_a_end", "t_b_end")

    def __init__(self, point, t_a, t_b, overlap=False, t_a_end=None, t_b_end=None):
        self.point = point
        self.t_a = t_a
        self.t_b = t_b
        self.overlap = overlap
        self.t_a_end = t_a_end
        self.t_b_end = t_b_end

    def __repr__(self):
        def g(x):
            return "None" if x is None else f"{x:.6g}"
        if self.overlap:
            return (f"CurveX(overlap a=[{g(self.t_a)},{g(self.t_a_end)}] "
                    f"b=[{g(self.t_b)},{g(self.t_b_end)}])")
        return f"CurveX(point={tuple(round(c, 6) for c in self.point)}, " \
               f"t_a={g(self.t_a)}, t_b={g(self.t_b)})"


def curve_curve(a, b, tol=1e-6, max_depth=40):
    """Intersect two rhino3dm curves. Returns a list of `CurveX`, possibly empty.

    `tol` is the distance tolerance used both to inflate bounding boxes and to
    accept a base-case hit. `a is b` is refused (self-intersection unsupported).
    """
    if a is b:
        raise ValueError("curve_curve does not support self-intersection "
                         "(a is b); pass two distinct curves")

    overlap = _detect_overlap(a, b, tol)
    if overlap is not None:
        return [overlap]
    return _point_hits(a, b, tol, max_depth)


def _point_hits(a, b, tol, max_depth):
    """Every point crossing of `a` and `b`, with no overlap check, from Rust
    (`native_intersect.point_hits`). A pair Rust does not intersect raises
    `native_intersect.CurveIntersectRefused` (a ValueError) naming why."""
    hits = _native().point_hits(a, b, tol, max_depth)
    return [CurveX(point, t_a, t_b) for point, t_a, t_b in hits]


def _native():
    try:
        from . import native_intersect
    except ImportError:          # loaded standalone (tests / probes)
        import native_intersect
    return native_intersect


# ---------------------------------------------------------------------------
# overlap detection
# ---------------------------------------------------------------------------

def _beyond_box(p, box, tol):
    """True when `p` (``(x, y, z)``) lies more than `tol` outside `box` along some axis.

    `box` is the ``(min, max)`` corners of rhino3dm's ``GetBoundingBox`` of a curve, which
    contains the whole curve (for a NURBS curve it is the control hull). Such a point is
    therefore more than `tol` from the curve, and the closest-point solve would also answer
    "not on it".
    """
    lo, hi = box
    return (p[0] < lo[0] - tol or p[0] > hi[0] + tol or p[1] < lo[1] - tol
            or p[1] > hi[1] + tol or p[2] < lo[2] - tol or p[2] > hi[2] + tol)


def _samples(curve, n):
    """``curve.PointAt(T0 + (T1 - T0) * i / n)`` for i = 0..n, as ``(x, y, z)``, from Rust
    (`native_nearest.sample`), bit-identical; a curve Rust does not sample is refused by
    name there."""
    try:
        from . import native_nearest
    except ImportError:          # loaded standalone (tests / probes)
        import native_nearest
    return native_nearest.sample(curve, n)


def _distances(curve, points, prepared):
    """``_dist_point_to_curve(curve, p, prepared=prepared)`` for each of `points`, in one
    `PreparedCurve.closest_many` native call. Refusals raise by name."""
    if not points:
        return []
    return [r.distance for r in prepared.closest_many(points)]


def _prepared(curve):
    """A `nearest.PreparedCurve` of `curve`, packed once for one operation's many queries."""
    return _nearest().PreparedCurve(curve)


_OVERLAP_SAMPLES = 120


def _detect_overlap(a, b, tol, samples=_OVERLAP_SAMPLES, run=3):
    """Return one overlap CurveX if a contiguous run of `a` lies on `b`, else None.

    A crossing or a tangency touches `b` at an isolated parameter (a run of 1),
    so requiring a run of >= `run` samples distinguishes a genuine overlap from a
    mere touch. Short overlaps below the sample spacing are missed (documented).
    The overlap ends are sample parameters, each within one sample step of the true end.
    """
    da = a.Domain
    prepared = _prepared(b)
    bb = b.GetBoundingBox()
    box = (_pt(bb.Min), _pt(bb.Max))
    points = _samples(a, samples)
    # a sample too far from b to lie on it needs no closest-point solve
    near = [i for i, p in enumerate(points) if not _beyond_box(p, box, tol)]
    on = [False] * (samples + 1)
    for i, dist in zip(near, _distances(b, [points[i] for i in near], prepared)):
        on[i] = dist <= tol
    # longest contiguous run of True
    best_i = best_len = cur_i = cur_len = 0
    for i, flag in enumerate(on):
        if flag:
            if cur_len == 0:
                cur_i = i
            cur_len += 1
            if cur_len > best_len:
                best_len, best_i = cur_len, cur_i
        else:
            cur_len = 0
    if best_len < run:
        return None
    t0 = da.T0 + (da.T1 - da.T0) * best_i / samples
    t1 = da.T0 + (da.T1 - da.T0) * (best_i + best_len - 1) / samples
    pa0 = a.PointAt(t0)
    tb0 = _closest_param(b, (pa0.X, pa0.Y, pa0.Z), prepared=prepared)
    pa1 = a.PointAt(t1)
    tb1 = _closest_param(b, (pa1.X, pa1.Y, pa1.Z), prepared=prepared)
    return CurveX((pa0.X, pa0.Y, pa0.Z), t0, tb0, overlap=True,
                  t_a_end=t1, t_b_end=tb1)


def _dist_point_to_curve(curve, p, prepared=None):
    """Distance from `p` to the closest point on `curve`, from the exact solver
    `nearest.closest_point_on_curve` (tolerance from `units.py`). `prepared` is
    `_prepared(curve)`, the same solver with the curve packed once."""
    return _closest_t_and_dist(curve, p, prepared)[1]


def _closest_param(curve, p, prepared=None):
    """Parameter of the closest point on `curve` to `p`, from the exact solver."""
    return _closest_t_and_dist(curve, p, prepared)[0]


# ---------------------------------------------------------------------------
# small helpers
# ---------------------------------------------------------------------------

def _pt(p):
    return (p.X, p.Y, p.Z)


# ---------------------------------------------------------------------------
# Split / Trim a curve where cutters cross it (policy in Rust: curvex_cut_policy)
# ---------------------------------------------------------------------------

def _native_cut_policy():
    try:
        from . import native_cut_policy
    except ImportError:          # loaded standalone (tests / probes)
        import native_cut_policy
    return native_cut_policy


def _closest_t_and_dist(curve, p, prepared=None):
    res = (prepared.closest(p) if prepared is not None
           else _nearest().closest_point_on_curve(curve, p))
    return res.t, res.distance


def _cutter_end_queries(curve, cutter, prepared=None):
    ends = []
    for p in (cutter.PointAtStart, cutter.PointAtEnd):
        ends.append(_closest_t_and_dist(curve, (p.X, p.Y, p.Z), prepared=prepared))
    return ends


def _trim_pieces(curve, t0, t1, ordered):
    """Cut each ordered interior interval from the ORIGINAL curve via SDK ``Curve.Trim``."""
    pieces, starts = [], []
    a = t0
    for t in ordered:
        head = curve.Trim(a, t)
        if head is None:
            continue
        pieces.append(head)
        starts.append(a)
        a = t
    if not pieces:
        return [curve]
    tail = curve.Trim(a, t1)
    if tail is None:                  # the last cut is too near the end: no piece after it
        tail = curve.Trim(starts.pop(), t1)
        pieces.pop()
    pieces.append(tail)
    return pieces


def split_curve_at(curve, params):
    """Split `curve` at each parameter in `params`; pieces returned in order.

    Every piece is cut from the ORIGINAL curve with `Curve.Trim(a, b)`, so each one
    keeps `curve`'s own parameterisation (report #146). Cut ordering and end-filtering
    are owned by Rust (`native_cut_policy.plan_splits`).
    """
    d = curve.Domain
    ordered, _ = _native_cut_policy().plan_splits(d.T0, d.T1, False, False, params)
    return _trim_pieces(curve, d.T0, d.T1, ordered)


def split_curve_by(curve, cutters, tol=1e-6, extend_cutting_lines=False, non_line_cutters=None):
    """Split `curve` where `cutters` cross it (this is the reference CAD application's Split).

    Returns the pieces in order. When nothing cuts the curve it returns a
    single-element list holding the ORIGINAL curve (not an empty list), so the
    caller can tell "unchanged" from "gone".

    When `extend_cutting_lines` is True, line cutters are extended to infinite lines
    by Rust (`native_cut_policy.extend_line_cutter_hits`); non-line cutters (arcs,
    circles, curved NURBS, multi-segment polylines) are NOT extended and, if
    `non_line_cutters` is provided, are appended to it.
    """
    cut_policy = _native_cut_policy()
    d = curve.Domain
    cutters = list(cutters)
    prepared = _prepared(curve) if cutters else None
    params = []
    for cutter in cutters:
        if extend_cutting_lines:
            if curve is cutter:
                raise ValueError("curve_curve does not support self-intersection "
                                 "(a is b); pass two distinct curves")
            ext_hits, extended = cut_policy.extend_line_cutter_hits(
                curve, cutter, True, tol, 40)
            if extended:
                if not ext_hits:
                    continue
                ends = _cutter_end_queries(curve, cutter, prepared=prepared)
                params.extend(cut_policy.snap_to_cutter_ends(
                    d.T0, d.T1, tol, [h[1] for h in ext_hits], ends))
                continue
            if non_line_cutters is not None:
                non_line_cutters.append(cutter)
        hits = curve_curve(curve, cutter, tol)
        overlap = next((x for x in hits if x.overlap), None)
        if overlap is None:
            if not hits:
                continue
            ends = _cutter_end_queries(curve, cutter, prepared=prepared)
            params.extend(cut_policy.snap_to_cutter_ends(
                d.T0, d.T1, tol, [x.t_a for x in hits], ends))
        else:
            point_hits = [x.t_a for x in _point_hits(curve, cutter, tol, 40)]
            ends = _cutter_end_queries(curve, cutter, prepared=prepared)
            params.extend(cut_policy.overlap_cut_params(
                d.T0, d.T1, tol, overlap.t_a, overlap.t_a_end,
                _OVERLAP_SAMPLES, point_hits, ends))
    return split_curve_at_params(curve, params)


def split_curve_at_params(curve, params):
    """Split `curve` at curve parameters `params` with Split's closed-curve rule:
    N cuts of a closed curve give N pieces, unless a cut is ON the seam.
    One unchanged piece when nothing cuts."""
    d = curve.Domain
    closed = _is_closed(curve)
    ordered, rejoin_seam = _native_cut_policy().plan_splits(
        d.T0, d.T1, closed, True, params)
    if not ordered:
        return [curve]
    pieces = _trim_pieces(curve, d.T0, d.T1, ordered)
    if rejoin_seam and len(pieces) >= 2:
        rejoined = _join([pieces[-1], pieces[0]])
        return [rejoined] + pieces[1:-1]
    return pieces


def trim_curve_by(curve, cutters, keep_point, tol=1e-6, pieces=None, extend_cutting_lines=False):
    """the reference CAD application's Trim: split by `cutters`, then DISCARD the piece the user clicked.

    `keep_point` is the location clicked to "trim away" (commands/trim.htm: "Select
    the parts ... to trim away"), so the piece nearest it is removed and the rest
    returned. Returns the curve unchanged (single-element list) when nothing cut
    it. `pieces`, when given, is ``split_curve_by(curve, cutters, tol)`` already computed
    for these arguments; passing it skips a second intersection pass.
    """
    if pieces is None:
        pieces = split_curve_by(
            curve, cutters, tol, extend_cutting_lines=extend_cutting_lines)
    if len(pieces) <= 1:
        return pieces
    distances = [_dist_point_to_curve(p, keep_point) for p in pieces]
    _drop, kept_indices = _native_cut_policy().trim_select(distances)
    return [pieces[i] for i in kept_indices]


def _is_closed(curve):
    try:
        return bool(curve.IsClosed)
    except Exception:  # noqa: BLE001
        return False


def _join(curves):
    pc = r3.PolyCurve()
    for c in curves:
        pc.Append(c)
    return pc
