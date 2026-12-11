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
import math

import rhino3dm as r3

_NEAREST = None


def _nearest():
    """The exact closest-point module, imported lazily (cached), or None if it
    cannot be loaded (then the sampled fallback is used)."""
    global _NEAREST
    if _NEAREST is None:
        try:
            from . import nearest as _n
        except ImportError:
            try:
                import nearest as _n
            except ImportError:
                import os as _os
                import sys as _sys
                _sys.path.insert(0, _os.path.dirname(_os.path.abspath(__file__)))
                try:
                    import nearest as _n
                except ImportError:
                    _n = False
        _NEAREST = _n
    return _NEAREST or None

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


def _native_nearest():
    """`native_nearest` (Rust sampling), or None if it cannot be loaded."""
    try:
        from . import native_nearest
    except ImportError:
        try:
            import native_nearest
        except ImportError:
            return None
    return native_nearest


def _samples(curve, n):
    """``curve.PointAt(T0 + (T1 - T0) * i / n)`` for i = 0..n, as ``(x, y, z)``.

    Rust answers where `native_nearest.sample` does (a NurbsCurve, a qualified LineCurve,
    PolylineCurve or PolyCurve),
    with the same bits; any other curve calls PointAt.
    """
    native = _native_nearest()
    if native is not None:
        try:
            got = native.sample(curve, n)
        except Exception:  # noqa: BLE001 -- PointAt remains the route
            got = None
        if got is not None:
            return got
    d = curve.Domain
    return [_pt(curve.PointAt(d.T0 + (d.T1 - d.T0) * i / n)) for i in range(n + 1)]


def _distances(curve, points, prepared):
    """``_dist_point_to_curve(curve, p, prepared=prepared)`` for each of `points`.

    One `PreparedCurve.closest_many` call answers them where it can: a single native call
    for a general NURBS curve, with the bits of the per-point solve. A degenerate domain
    (which the per-point solve refuses) or any refusal takes the per-point route, which
    keeps its own fallback.
    """
    if prepared is not None and points:
        d = curve.Domain
        if d.T1 > d.T0:
            try:
                return [r.distance for r in prepared.closest_many(points)]
            except Exception:  # noqa: BLE001
                pass
    return [_dist_point_to_curve(curve, p, prepared=prepared) for p in points]


def _prepared(curve):
    """A `nearest.PreparedCurve` of `curve`, packed once for one operation's many queries.

    None when the exact solver is unavailable; the callers then take the sampled route.
    """
    near = _nearest()
    if near is None:
        return None
    try:
        return near.PreparedCurve(curve)
    except Exception:  # noqa: BLE001
        return None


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


def _dist_point_to_curve(curve, p, samples=200, prepared=None):
    """Distance from `p` to the closest point on `curve`.

    Uses the exact solver `nearest.closest_point_on_curve`, whose tolerance comes from
    `units.py`; the old coarse-sample estimate survives only as a fallback if that route
    raises. `prepared` is `_prepared(curve)`, the same solver with the curve packed once.
    """
    near = _nearest()
    if near is not None:
        try:
            if prepared is not None:
                return prepared.closest(p).distance
            return near.closest_point_on_curve(curve, p).distance
        except Exception:  # noqa: BLE001
            pass
    q = curve.PointAt(_closest_param_sampled(curve, p, samples))
    return math.dist(p, (q.X, q.Y, q.Z))


def _closest_param(curve, p, samples=200, prepared=None):
    """Parameter of the closest point on `curve` to `p`.

    Delegates to the exact `nearest.closest_point_on_curve`. The old
    coarse-sample-then-golden-section estimate below seeded both this function and the
    overlap detector from 200 uniform samples, which can bracket the wrong local minimum
    when the true closest point falls between samples. It survives only as a fallback
    when the exact route raises. `prepared` is as for :func:`_dist_point_to_curve`.
    """
    near = _nearest()
    if near is not None:
        try:
            if prepared is not None:
                return prepared.closest(p).t
            return near.closest_point_on_curve(curve, p).t
        except Exception:  # noqa: BLE001
            pass
    return _closest_param_sampled(curve, p, samples)


def _closest_param_sampled(curve, p, samples=200):
    """Parameter of the closest point on `curve` to `p`: coarse sample, then a
    golden-section refine over the best sample's neighbourhood (so the returned
    distance is the true closest distance, not the nearest-sample distance)."""
    d = curve.Domain
    best_t, best = d.T0, math.inf
    for i in range(samples + 1):
        t = d.T0 + (d.T1 - d.T0) * i / samples
        q = curve.PointAt(t)
        dd = math.dist(p, (q.X, q.Y, q.Z))
        if dd < best:
            best, best_t = dd, t
    step = (d.T1 - d.T0) / samples
    lo = max(d.T0, best_t - step)
    hi = min(d.T1, best_t + step)

    def dist_at(t):
        q = curve.PointAt(t)
        return math.dist(p, (q.X, q.Y, q.Z))

    gr = (math.sqrt(5.0) - 1.0) / 2.0
    c1 = hi - gr * (hi - lo)
    c2 = lo + gr * (hi - lo)
    f1, f2 = dist_at(c1), dist_at(c2)
    for _ in range(60):
        if hi - lo < 1e-15:
            break
        if f1 < f2:
            hi, c2, f2 = c2, c1, f1
            c1 = hi - gr * (hi - lo)
            f1 = dist_at(c1)
        else:
            lo, c1, f1 = c1, c2, f2
            c2 = lo + gr * (hi - lo)
            f2 = dist_at(c2)
    return 0.5 * (lo + hi)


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
    near = _nearest()
    if near is not None:
        try:
            res = (prepared.closest(p) if prepared is not None
                   else near.closest_point_on_curve(curve, p))
            return res.t, res.distance
        except Exception:  # noqa: BLE001
            pass
    t = _closest_param_sampled(curve, p)
    q = curve.PointAt(t)
    return t, math.dist(p, (q.X, q.Y, q.Z))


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


def split_curve_by(curve, cutters, tol=1e-6):
    """Split `curve` where `cutters` cross it (this is the reference CAD application's Split).

    Returns the pieces in order. When nothing cuts the curve it returns a
    single-element list holding the ORIGINAL curve (not an empty list), so the
    caller can tell "unchanged" from "gone".
    """
    cut_policy = _native_cut_policy()
    d = curve.Domain
    cutters = list(cutters)
    prepared = _prepared(curve) if cutters else None
    params = []
    for cutter in cutters:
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


def trim_curve_by(curve, cutters, keep_point, tol=1e-6, pieces=None):
    """the reference CAD application's Trim: split by `cutters`, then DISCARD the piece the user clicked.

    `keep_point` is the location clicked to "trim away" (commands/trim.htm: "Select
    the parts ... to trim away"), so the piece nearest it is removed and the rest
    returned. Returns the curve unchanged (single-element list) when nothing cut
    it. `pieces`, when given, is ``split_curve_by(curve, cutters, tol)`` already computed
    for these arguments; passing it skips a second intersection pass.
    """
    if pieces is None:
        pieces = split_curve_by(curve, cutters, tol)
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
