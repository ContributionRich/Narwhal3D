"""Curve/curve intersection for rhino3dm curves (pure: rhino3dm only, no bpy).

rhino3dm ships only analytic primitive intersections
(`Intersection.LineLine/LineCircle/...`); there is nothing for a general
curve/curve intersection, which `Trim`, `Split`, `Fillet`, `CurveBoolean`,
`Extend` and intersection-`Divide` all need.

ALGORITHM -- recursive bounding-box subdivision:

* A NURBS curve lies inside the bounding box of its control polygon (convex-hull
  property), and `Curve.GetBoundingBox` returns exactly that, so two spans whose
  boxes (inflated by `tol`) do not overlap cannot intersect and are pruned.
* Otherwise each still-curved span is halved with `Curve.Split` (exact, and it
  PRESERVES the original parameterisation -- MEASURED -- so a sub-curve's
  parameter is directly a parameter on the input curve), and the pairs recurse.
* A near-linear span pair is the base case: `Intersection.LineLine` on the two
  chords (falling back to the closest approach of the two segments when the
  chords are parallel -- the tangent case), then a few Newton steps on the true
  sub-curves refine the hit. A depth limit stops the otherwise non-terminating
  recursion at a tangency, where the boxes overlap to arbitrary depth.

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
    """Every point crossing of `a` and `b`, with no overlap check: the native solver when it
    applies, else the Python subdivision."""
    native = _native_point_hits(a, b, tol, max_depth)
    if native is not None:
        return [CurveX(point, t_a, t_b) for point, t_a, t_b in native]
    hits = []
    _subdivide(a, b, tol, 0, max_depth, hits)
    return _dedupe(hits, tol)


def _native_point_hits(a, b, tol, max_depth):
    """`_dedupe(_subdivide(...))` from Rust for two valid NURBS curves, or None.

    `native_intersect` repeats the recursion with `Split`, `GetBoundingBox`, `PointAt`
    and `Intersection.LineLine` ported from openNURBS, bit for bit. MEASURED
    (i7-9700K): the recursion took 45-54 ms on a pair of 20-point cubics or a cubic
    and a circle. Any other curve keeps the Python recursion.
    """
    try:
        from . import native_intersect
    except ImportError:          # loaded standalone (tests / probes)
        import native_intersect
    return native_intersect.point_hits(a, b, tol, max_depth)


# ---------------------------------------------------------------------------
# recursion
# ---------------------------------------------------------------------------

def _subdivide(ca, cb, tol, depth, max_depth, out):
    if not _boxes_overlap(ca.GetBoundingBox(), cb.GetBoundingBox(), tol):
        return
    a_lin = _is_linear_enough(ca, tol)
    b_lin = _is_linear_enough(cb, tol)
    forced = depth >= max_depth
    if (a_lin and b_lin) or forced:
        hit = _base_case(ca, cb, tol)
        if hit is not None:
            out.append(hit)
        return
    a_parts = (ca,) if a_lin else (_split_mid(ca) or (ca,))
    b_parts = (cb,) if b_lin else (_split_mid(cb) or (cb,))
    if a_parts == (ca,) and b_parts == (cb,):
        # neither could be split further -> treat as base case (avoid infinite loop)
        hit = _base_case(ca, cb, tol)
        if hit is not None:
            out.append(hit)
        return
    for x in a_parts:
        for y in b_parts:
            _subdivide(x, y, tol, depth + 1, max_depth, out)


def _split_mid(c):
    d = c.Domain
    tm = 0.5 * (d.T0 + d.T1)
    try:
        pieces = c.Split(tm)
    except Exception:  # noqa: BLE001
        return None
    if not pieces or len(pieces) < 2 or pieces[0] is None or pieces[1] is None:
        return None
    return (pieces[0], pieces[1])


def _base_case(ca, cb, tol):
    a0, a1 = _pt(ca.PointAtStart), _pt(ca.PointAtEnd)
    b0, b1 = _pt(cb.PointAtStart), _pt(cb.PointAtEnd)
    # chord parameters u (on a's chord) and v (on b's chord), both in [0, 1]
    la = r3.Line(ca.PointAtStart, ca.PointAtEnd)
    lb = r3.Line(cb.PointAtStart, cb.PointAtEnd)
    ok, u, v = r3.Intersection.LineLine(la, lb)
    if ok and _in01(u) and _in01(v):
        u = _clamp(u, 0.0, 1.0)
        v = _clamp(v, 0.0, 1.0)
    else:
        # parallel chords / crossing outside the segments: closest approach
        u, v = _segment_closest(a0, a1, b0, b1)

    da, db = ca.Domain, cb.Domain
    t_a = da.T0 + (da.T1 - da.T0) * u
    t_b = db.T0 + (db.T1 - db.T0) * v
    t_a, t_b, gap, point = _newton(ca, cb, t_a, t_b)
    if gap > max(tol, 1e-9):
        return None
    return CurveX(point, t_a, t_b)


# ---------------------------------------------------------------------------
# Newton refinement on the true sub-curves
# ---------------------------------------------------------------------------

def _newton(ca, cb, t_a, t_b, iters=20):
    da, db = ca.Domain, cb.Domain
    for _ in range(iters):
        Pa, Pb = ca.PointAt(t_a), cb.PointAt(t_b)
        fx, fy, fz = Pa.X - Pb.X, Pa.Y - Pb.Y, Pa.Z - Pb.Z
        gap = math.sqrt(fx * fx + fy * fy + fz * fz)
        if gap <= 1e-14:
            return t_a, t_b, gap, (Pa.X, Pa.Y, Pa.Z)
        va = _velocity(ca, t_a)
        vb = _velocity(cb, t_b)
        # solve [va, -vb] . [dta, dtb] = -(Pa - Pb), in the plane of largest spread
        step = _solve2(va, vb, (fx, fy, fz))
        if step is None:
            break                       # singular (parallel) -> tangency
        dta, dtb = step
        next_a = _clamp(t_a - dta, da.T0, da.T1)
        next_b = _clamp(t_b - dtb, db.T0, db.T1)
        if next_a == t_a and next_b == t_b:
            break                       # fixed point: the remaining iterations would repeat it
        t_a, t_b = next_a, next_b
    Pa, Pb = ca.PointAt(t_a), cb.PointAt(t_b)
    gap = math.dist((Pa.X, Pa.Y, Pa.Z), (Pb.X, Pb.Y, Pb.Z))
    mid = ((Pa.X + Pb.X) / 2, (Pa.Y + Pb.Y) / 2, (Pa.Z + Pb.Z) / 2)
    return t_a, t_b, gap, mid


def _solve2(va, vb, f):
    """Solve [va -vb][dta dtb]^T = f for the two best-conditioned coordinates."""
    # unknowns dta, dtb; equations per coordinate: va[k]*dta - vb[k]*dtb = f[k]
    coords = (0, 1, 2)
    best = None
    for i in coords:
        for j in coords:
            if j <= i:
                continue
            a11, a12 = va[i], -vb[i]
            a21, a22 = va[j], -vb[j]
            det = a11 * a22 - a12 * a21
            if best is None or abs(det) > abs(best[0]):
                best = (det, a11, a12, a21, a22, f[i], f[j])
    if best is None or abs(best[0]) < 1e-18:
        return None
    det, a11, a12, a21, a22, c1, c2 = best
    dta = (c1 * a22 - a12 * c2) / det
    dtb = (a11 * c2 - c1 * a21) / det
    return dta, dtb


def _velocity(c, t):
    d = c.Domain
    h = (d.T1 - d.T0) * 1e-6
    if h <= 0:
        h = 1e-9
    t0 = max(t - h, d.T0)
    t1 = min(t + h, d.T1)
    if t1 <= t0:
        t1 = min(d.T1, t0 + h)
    p0, p1 = c.PointAt(t0), c.PointAt(t1)
    dt = (t1 - t0) or 1e-12
    return ((p1.X - p0.X) / dt, (p1.Y - p0.Y) / dt, (p1.Z - p0.Z) / dt)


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
# dedupe + small geometry helpers
# ---------------------------------------------------------------------------

def _dedupe(hits, tol):
    thresh = max(tol, 1e-9)
    kept = []
    for h in sorted(hits, key=lambda x: x.t_a):
        if any(math.dist(h.point, k.point) <= thresh for k in kept):
            continue
        kept.append(h)
    return kept


def _boxes_overlap(a, b, tol):
    return (a.Min.X - tol <= b.Max.X and b.Min.X - tol <= a.Max.X and
            a.Min.Y - tol <= b.Max.Y and b.Min.Y - tol <= a.Max.Y and
            a.Min.Z - tol <= b.Max.Z and b.Min.Z - tol <= a.Max.Z)


def _is_linear_enough(c, tol):
    d = c.Domain
    a, b = _pt(c.PointAtStart), _pt(c.PointAtEnd)
    dev = 0.0
    for f in (0.25, 0.5, 0.75):
        t = d.T0 + (d.T1 - d.T0) * f
        dev = max(dev, _point_line_dist(_pt(c.PointAt(t)), a, b))
    return dev <= tol


def _point_line_dist(p, a, b):
    ax, ay, az = a
    bx, by, bz = b
    px, py, pz = p
    ux, uy, uz = bx - ax, by - ay, bz - az
    ulen = math.sqrt(ux * ux + uy * uy + uz * uz)
    if ulen < 1e-15:
        return math.dist(p, a)
    wx, wy, wz = px - ax, py - ay, pz - az
    cx = wy * uz - wz * uy
    cy = wz * ux - wx * uz
    cz = wx * uy - wy * ux
    return math.sqrt(cx * cx + cy * cy + cz * cz) / ulen


def _segment_closest(p1, p2, p3, p4):
    """Parameters (s, t) in [0,1] of the closest points on segments p1p2, p3p4."""
    d1 = tuple(p2[i] - p1[i] for i in range(3))
    d2 = tuple(p4[i] - p3[i] for i in range(3))
    r = tuple(p1[i] - p3[i] for i in range(3))
    a = sum(d1[i] * d1[i] for i in range(3))
    e = sum(d2[i] * d2[i] for i in range(3))
    f = sum(d2[i] * r[i] for i in range(3))
    if a < 1e-18 and e < 1e-18:
        return 0.0, 0.0
    if a < 1e-18:
        return 0.0, _clamp(f / e, 0.0, 1.0)
    c = sum(d1[i] * r[i] for i in range(3))
    if e < 1e-18:
        return _clamp(-c / a, 0.0, 1.0), 0.0
    bb = sum(d1[i] * d2[i] for i in range(3))
    denom = a * e - bb * bb
    s = _clamp((bb * f - c * e) / denom, 0.0, 1.0) if denom > 1e-18 else 0.0
    t = (bb * s + f) / e
    if t < 0.0:
        t = 0.0
        s = _clamp(-c / a, 0.0, 1.0)
    elif t > 1.0:
        t = 1.0
        s = _clamp((bb - c) / a, 0.0, 1.0)
    return s, t


def _pt(p):
    return (p.X, p.Y, p.Z)


def _in01(x, slack=1e-9):
    return -slack <= x <= 1.0 + slack


def _clamp(x, lo, hi):
    return lo if x < lo else hi if x > hi else x


# ---------------------------------------------------------------------------
# Split / Trim a curve where cutters cross it
# ---------------------------------------------------------------------------

def split_curve_at(curve, params):
    """Split `curve` at each parameter in `params`; pieces returned in order.

    Every piece is cut from the ORIGINAL curve with `Curve.Trim(a, b)`, so each one
    keeps `curve`'s own parameterisation. MEASURED (report #146): splitting the shrinking
    tail instead is wrong for a PolyCurve. `Split(t)` 8.8e-8 past a segment joint drops
    the sliver and maps the tail's domain ``[t..end]`` onto a segment that really starts
    at the joint, so every later cut on that tail landed up to 5e-7 off its crossing.
    A cut too close to the previous one for `Trim` to make a piece is skipped, as `Split`
    skipped it. Parameters at the curve's own ends are ignored (they would only shave
    off an empty piece).
    """
    d = curve.Domain
    ordered = sorted(t for t in params if d.T0 + 1e-9 < t < d.T1 - 1e-9)
    pieces, starts = [], []
    a = d.T0
    for t in ordered:
        head = curve.Trim(a, t)
        if head is None:
            continue
        pieces.append(head)
        starts.append(a)
        a = t
    if not pieces:
        return [curve]
    tail = curve.Trim(a, d.T1)
    if tail is None:                  # the last cut is too near the end: no piece after it
        tail = curve.Trim(starts.pop(), d.T1)
        pieces.pop()
    pieces.append(tail)
    return pieces


def split_curve_by(curve, cutters, tol=1e-6):
    """Split `curve` where `cutters` cross it (this is the reference CAD application's Split).

    Returns the pieces in order. When nothing cuts the curve it returns a
    single-element list holding the ORIGINAL curve (not an empty list), so the
    caller can tell "unchanged" from "gone".

    A CLOSED curve needs special handling: it already has a seam, so a single cut
    opens it into ONE curve (closed -> open), and N cuts give N pieces -- not
    N+1. `split_curve_at` on a closed curve yields the extra seam piece, so the
    first and last pieces (which meet at the seam, not at a real cut) are rejoined.
    """
    params = []
    for cutter in cutters:
        hits = curve_curve(curve, cutter, tol)
        overlap = next((x for x in hits if x.overlap), None)
        if overlap is None:
            params.extend(_snap_to_cutter_ends(curve, cutter, [x.t_a for x in hits], tol))
        else:
            params.extend(_overlap_cut_params(curve, cutter, overlap, tol))
    return split_curve_at_params(curve, params)


def _overlap_cut_params(curve, cutter, overlap, tol):
    """Cut parameters on `curve` for a `cutter` that partly overlaps it.

    Every genuine crossing of the pair is kept, and so are the two overlap ends, where the
    curve leaves the cutter and Trim must cut. `_detect_overlap` only knows those ends to one
    sample step `h`, so each departure is located in [lo - h, lo] at the start and [hi, hi + h]
    at the end. Where a cutter END lies on the curve (the usual case) that end is projected onto
    the curve with the nearest solver, which is exact. Otherwise the point solver decides: the
    smallest hit in the start window and the largest in the end window, and hits strictly inside
    the overlap (the solver reporting the shared stretch) are dropped. Approximate: that solver
    candidate is only as accurate as the point solver's leaves, and if the solver has no hit in a
    window the sampled end is used, which is one sample step (`h`) from the true departure.
    Caveat: a genuine crossing lying inside one of those windows is indistinguishable from a
    departure and is not kept separately.
    """
    d = curve.Domain
    h = (d.T1 - d.T0) / _OVERLAP_SAMPLES
    lo, hi = overlap.t_a, overlap.t_a_end
    hits = [x.t_a for x in _point_hits(curve, cutter, tol, 40)]
    keep = [t for t in hits if t < lo - h or t > hi + h]
    starts = [t for t in hits if lo - h <= t <= lo]
    ends = [t for t in hits if hi <= t <= hi + h]
    keep.append(_departure(curve, cutter, lo - h, lo, min(starts) if starts else lo, tol))
    keep.append(_departure(curve, cutter, hi, hi + h, max(ends) if ends else hi, tol))
    return keep


def _snap_to_cutter_ends(curve, cutter, params, tol):
    """`params` (crossings of `cutter` on `curve`), each moved onto the exact parameter of a
    cutter END lying on `curve` when it is that end's crossing.

    MEASURED (report #146): a C-shaped cutter whose end touches a rectangle's corner, its end
    leg collinear with the rectangle's edge, came back from the point solver at t=6.000000108
    for the corner at t=6, 6.5e-7 along the edge, so Trim left that much of the picked piece
    on the remainder. A grazing contact is the solver's weak case; the touching end itself is
    exact, so its nearest-point parameter is used. Parameters further than 1e-6 of the span
    from every such end are kept as the solver gave them.
    """
    if not params:
        return params
    d = curve.Domain
    near = (d.T1 - d.T0) * 1e-6
    ends = []
    for p in (cutter.PointAtStart, cutter.PointAtEnd):
        pt = (p.X, p.Y, p.Z)
        if _dist_point_to_curve(curve, pt) <= tol:
            ends.append(_closest_param(curve, pt))
    out = []
    for t in params:
        q = min(ends, key=lambda e: abs(e - t), default=None)
        out.append(q if q is not None and abs(q - t) <= near else t)
    return out


def _departure(curve, cutter, window_lo, window_hi, solver_t, tol):
    """Exact parameter where a cutter END lies on `curve` inside the window, else `solver_t`."""
    for p in (cutter.PointAtStart, cutter.PointAtEnd):
        pt = (p.X, p.Y, p.Z)
        if _dist_point_to_curve(curve, pt) <= tol:
            t = _closest_param(curve, pt)
            if window_lo <= t <= window_hi:
                return t
    return solver_t


def split_curve_at_params(curve, params):
    """Split `curve` at curve parameters `params` with Split's closed-curve rule (see
    `split_curve_by`): N cuts of a closed curve give N pieces, unless a cut is ON the
    seam. One unchanged piece when nothing cuts."""
    params = _dedupe_params(curve, params)
    if not params:
        return [curve]
    pieces = split_curve_at(curve, params)
    if _is_closed(curve) and len(pieces) >= 2:
        # A cutter crossing AT the seam is a real cut, and then the seam pieces must
        # NOT be rejoined. MEASURED: a circle cut by a diameter through its seam (x axis,
        # t = 0 and pi) came back as ONE piece -- the pi cut opened it and the rejoin
        # closed the seam cut back up -- so Split reported "not crossed".
        d = curve.Domain
        eps = (d.T1 - d.T0) * 1e-7
        if any(abs(t - d.T0) <= eps or abs(t - d.T1) <= eps for t in params):
            return pieces
        # first and last meet at the seam (param 0), which is not a real cut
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
    drop = min(range(len(pieces)),
               key=lambda i: _dist_point_to_curve(pieces[i], keep_point))
    return [p for i, p in enumerate(pieces) if i != drop]


def _dedupe_params(curve, params):
    d = curve.Domain
    span_tol = (d.T1 - d.T0) * 1e-7
    out = []
    for t in sorted(params):
        if not out or t - out[-1] > span_tol:
            out.append(t)
    return out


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
