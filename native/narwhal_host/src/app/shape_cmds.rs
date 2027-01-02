// SPDX-License-Identifier: GPL-3.0-or-later
//! FilletCorners, RemapCPlane, MakeHole and FitCrv (`fit_crv`), run by the host itself.
//!
//! * FilletCorners: every kink of a selected polyline gets a tangent arc of one radius.
//!   The result is ONE exact degree-2 NURBS curve: each straight piece is the line
//!   elevated to degree 2 and each arc is the rational quadratic Bezier whose middle
//!   weight is `cos(turn / 2)` -- a true circular arc, never a polygon. A corner whose
//!   two tangent points would overrun a neighbouring segment (counting the fillet at the
//!   other end of that segment) is skipped and reported.
//!   MEASURED (help FilletCorners): polycurves too. A degree-2 curve made of Bezier
//!   pieces that are each a line or an exact circular arc (the form this command and the
//!   arc producers write) gets the exact tangent arc at every line-line, line-arc and
//!   arc-line kink: the fillet centre is the intersection of the two pieces offset by the
//!   radius (a line offset is a line, an arc offset the concentric circle), the tangent
//!   points are exact, and each trimmed arc is again one rational quadratic piece.
//!   Refused by name (not implemented yet, the curve unchanged): arc-arc kinks, kinks
//!   whose pieces do not lie in one plane, pieces that are neither lines nor arcs, and
//!   other degrees.
//! * RemapCPlane: the selected objects move by the rigid frame-to-frame transform from
//!   the CPlane active when the command started to the target CPlane (a clicked
//!   viewport's, a world plane or a named CPlane), through `geom::transform` (recipe
//!   `xform` or the OCCT transform for a master -- exact). Copy=Yes keeps the originals.
//! * MakeHole: each closed planar curve is extruded into an exact solid tool along its
//!   plane normal (oriented with the CPlane Z) and subtracted from the target solid with
//!   the exact OCCT Boolean, recorded as a recipe tree. Enter cuts through; a typed depth
//!   or a picked point makes a blind hole. The target is replaced as ONE Undo record.
//!
//! OURS (flagged): FilletCorners' sticky radius starts at 1; RemapCPlane Copy defaults to
//! No; MakeHole's direction is always NormalToCurve (the other directions, DeleteInput,
//! BothSides and InfinitePlane are not implemented yet and say so); a hole tool that
//! leaves the target's faces and bounds unchanged is reported as missing it. None of
//! these commands draws a live preview yet (display only).
use super::{App, Changed};
use crate::document::{Geometry, NurbsCurve};
use crate::tess::P3;
use narwhal_command_core::protocol::StepKind;
use narwhal_host_document as hd;

pub(super) const NAMES: &[&str] = &[
    "MeshPatch",
    "MoveUntrimmedFace",
    "MoveUntrimmedEdge",
    "ApplyCrv",
    "FitCurveToSurface",
    "Crv2View",
    "Match",
    "OrientCrvToEdge",
    "RevolvedHole",
    "PlaceHole",
    "FilletSrfToRail",
    "FilletSrfCrv",
    "ExtrudeSrfToBoundary",
    "SphereTangentToThreeSurfaces",
    "SplitRefitSurface",
    "FixedLengthCrvEdit",
    "Splop",
    "ArraySrf",
    "Bounce",
    "ContinueCurve",
    "ContinueInterpCrv",
    "MoveCrv",
    "CutPlane",
    "NetworkSrf",
    "Patch",
    "BlendSrf",
    "CurvatureGraph",
    "ExtractCurvatureGraph",
    "CreateUVCrv",
    "CurvatureGraphOff",
    // ShowKnots (#1850): `show_knots`.
    "ShowKnots",
    "ExtrudeCrvAlongCrv",
    "FilletSrf",
    "ChamferSrf",
    "VariableFilletSrf",
    "VariableChamferSrf",
    "VariableOffsetSrf",
    "FilletCorners",
    "RemapCPlane",
    "MakeHole",
    "RoundHole",
    "SimplifyCrv",
    "MoveHole",
    "CopyHole",
    "MirrorHole",
    "RotateHole",
    "ArrayHolePolar",
    "ShowDir",
    "ShowDirOff",
    "ShowEdges",
    "ShowEdgesOff",
    "ZoomNaked",
    "ZoomNonManifold",
    "DraftAngleAnalysis",
    "DraftAngleAnalysisOff",
    "EMap",
    "EMapOff",
    "ThicknessAnalysis",
    "ThicknessAnalysisOff",
    "FitCrv",
    "RebuildCrvNonUniform",
    "Convert",
    "Boss",
    "Fin",
    "OffsetCrvOnSrf",
    "IntersectSelf",
    "MatchProperties",
    // MatchAnnotation (#1862): `match_props`.
    "MatchAnnotation",
    "LineThroughPt",
    "ApplyMeshUVN",
    // Clipping planes and lights (`cliplight`).
    "ClippingPlane",
    "DisableClippingPlane",
    "SelClippingPlane",
    "SelClippingPlaneInViewport",
    "SelLight",
    "PointLight",
    "DirectionalLight",
    "Spotlight",
    "SetViewToSpotlight",
    "SetSpotlightToView",
];

/// MoveHole / CopyHole (`move_hole`): pick the solid, then holes and points.
fn hole_cmd(name: &str) -> bool {
    matches!(
        name,
        "MoveHole" | "CopyHole" | "MirrorHole" | "RotateHole" | "ArrayHolePolar"
    )
}

/// ExtractCurvatureGraph / CreateUVCrv (`graph_uv`), ZoomNaked / ZoomNonManifold
/// (`zoom_edges`) and DraftAngleAnalysis (`draft_angle`): pick objects, then they run.
fn picks_then_runs(name: &str) -> bool {
    matches!(
        name,
        "ExtractCurvatureGraph"
            | "CreateUVCrv"
            | "ZoomNaked"
            | "ZoomNonManifold"
            | "DraftAngleAnalysis"
            | "EMap"
            | "ThicknessAnalysis"
    )
}

/// FilletSrf / ChamferSrf (`srf_fillet`): pick two surfaces with their side points.
fn srf_cmd(name: &str) -> bool {
    matches!(name, "FilletSrf" | "ChamferSrf") || super::var_srf::is_var(name)
}

/// A coincidence / collinearity tolerance (model units, and for unit vectors).
const EPS: f64 = 1e-9;

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Stage {
    /// Picking objects (Enter finishes).
    Objects,
    /// FilletCorners radius.
    Radius,
    /// RemapCPlane target CPlane.
    Target,
    /// MakeHole target solid.
    Solid,
    /// MakeHole depth.
    Depth,
    /// RoundHole: the next hole's centre (Enter finishes).
    Centre,
    /// MoveHole / CopyHole: holes, the base point, then the targets.
    Hole,
    /// FilletSrf / ChamferSrf (`srf_fillet`): the two surfaces, each on the side to keep.
    Srf,
    /// FitCrv: the options; Enter fits.
    Fit,
    /// Fin: the height and options; Enter builds.
    Height,
    /// CutPlane (`cut_plane`): the start, then the end, of each cutting line.
    Cut,
    /// ArraySrf / Bounce / ContinueCurve / MoveCrv (`step_cmds`): their own steps.
    Step,
    /// ExtrudeCrvAlongCrv SubCurve: the two points along the path.
    Along,
}

pub(super) struct Running {
    pub(super) name: &'static str,
    stage: Stage,
    pub(super) picked: Vec<String>,
    /// Patch (Method=LoopFill/Square): picked surface edges as (object id,
    /// OCCT edge index), clicked or preselected before the command.
    pub(super) edges: Vec<(String, u32)>,
    /// Patch edit mode (double-click): the surface being edited (object id
    /// string); building replaces it instead of adding a new surface.
    pub(super) edit_target: Option<String>,
    /// ArraySrf / Bounce / ContinueCurve / MoveCrv: their step state.
    pub(super) step: super::step_cmds::State,
    /// RemapCPlane: the source CPlane (active when the command started).
    source: [P3; 4],
    copy: bool,
    /// MakeHole / RoundHole: the target solid (RoundHole: its latest drilled form).
    solid: Option<String>,
    /// RoundHole: the solid before each hole drilled this run (`Undo` pops one).
    drilled: Vec<String>,
    /// MoveHole / CopyHole: the picked holes and points.
    hole: super::move_hole::State,
    /// FilletSrf / ChamferSrf: the picked surfaces and side points.
    srf: super::srf_fillet::Picks,
    /// VariableFilletSrf / VariableChamferSrf / VariableOffsetSrf: the handle step (B38.36).
    pub(super) vh: Option<super::var_handles::Handles>,
    /// FitCrv: the typed tolerance (none: the document's).
    tolerance: Option<f64>,
    /// CutPlane: the start of the line being picked.
    cut: Option<P3>,
    /// CutPlane 3Point: the edge points picked so far (`None`: line mode).
    cut3: Option<Vec<P3>>,
    /// Fin: where its height prompts are.
    fin: super::fin::Flow,
    /// ExtrudeCrvAlongCrv: the SubCurve / ToBoundary state of this run.
    along: super::crv_along::Run,
}

/// Sticky values between runs.
pub(super) struct Sticky {
    radius: f64,
    depth: Option<f64>,
    pub(super) srf: super::srf_fillet::Sticky,
    fit: super::fit_crv::Sticky,
    nonuniform: super::rebuild_nonuniform::Sticky,
    convert: super::convert::Sticky,
    along: super::crv_along::Sticky,
    boss: super::boss::Sticky,
    fin: super::fin::Sticky,
    offset_srf: super::offset_on_srf::Sticky,
    matchp: super::match_props::Sticky,
    pub(super) patch: super::patch::Sticky,
    uvn: super::apply_mesh_uvn::Sticky,
    pub(super) step: super::step_cmds::Sticky,
}

impl Default for Sticky {
    fn default() -> Self {
        // OURS: the first radius offered.
        Self {
            radius: 1.0,
            depth: None,
            srf: Default::default(),
            fit: Default::default(),
            nonuniform: Default::default(),
            convert: Default::default(),
            along: Default::default(),
            boss: Default::default(),
            fin: Default::default(),
            offset_srf: Default::default(),
            // OURS: every MatchProperties toggle on.
            matchp: [true; 8],
            patch: Default::default(),
            uvn: Default::default(),
            step: Default::default(),
        }
    }
}

fn quiet() -> Changed {
    Changed {
        redraw: true,
        ..Default::default()
    }
}

fn edited() -> Changed {
    Changed {
        redraw: true,
        geometry: true,
        upload: true,
    }
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add(a: P3, b: P3) -> P3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn mul(a: P3, s: f64) -> P3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn len(a: P3) -> f64 {
    dot(a, a).sqrt()
}
fn unit(a: P3) -> P3 {
    mul(a, 1.0 / len(a))
}

fn py_g(v: f64) -> String {
    narwhal_pure_core::coords_message::py_format_g(if v == 0.0 { 0.0 } else { v })
}

/// What [`fillet_corners`] made of one polyline.
#[derive(Debug, PartialEq)]
pub(super) struct Filleted {
    pub curve: NurbsCurve,
    pub filleted: usize,
    pub skipped: usize,
}

/// One quadratic piece: start, middle control point, end, middle weight, length.
type Piece = (P3, P3, P3, f64, f64);

/// The exact corner fillet of a degree-1 curve's control polygon (see the module doc).
pub(super) fn fillet_corners(c: &NurbsCurve, radius: f64) -> Result<Filleted, String> {
    if !(radius.is_finite() && radius > 0.0) {
        return Err("the radius must be a positive number".into());
    }
    if c.order == 3 {
        return fillet_polycurve(c, radius);
    }
    if c.order != 2 {
        return Err(
            "only polylines and line-and-arc curves are filleted yet -- other curves are not \
             implemented yet"
                .into(),
        );
    }
    let mut p: Vec<P3> = c
        .cvs
        .chunks_exact(4)
        .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
        .collect();
    p.dedup_by(|b, a| len(sub(*a, *b)) <= EPS);
    if p.len() < 3 {
        return Err("the polyline has no corner".into());
    }
    let closed = len(sub(p[0], p[p.len() - 1])) <= EPS;
    if closed {
        p.pop();
    }
    let n = p.len();
    if closed && n < 3 {
        return Err("the polyline has no corner".into());
    }
    let seg = |i: usize| (p[i], p[(i + 1) % n]); // segment i: p[i] -> p[i+1]
    let segs = if closed { n } else { n - 1 };
    // Per vertex: the tangent distance of its fillet (0 = no corner there).
    let mut t = vec![0.0f64; n];
    let mut turn = vec![0.0f64; n];
    for i in 0..n {
        if !closed && (i == 0 || i == n - 1) {
            continue;
        }
        let prev = p[(i + n - 1) % n];
        let next = p[(i + 1) % n];
        let u = unit(sub(p[i], prev));
        let v = unit(sub(next, p[i]));
        let s = len(cross(u, v));
        let alpha = s.atan2(dot(u, v));
        if s <= EPS {
            // Tangent (straight through) or a full reversal: no fillet.
            continue;
        }
        turn[i] = alpha;
        t[i] = radius * (alpha / 2.0).tan();
    }
    // Skip a corner whose trims, together with the other end's, overrun a segment.
    let wanted: Vec<bool> = t.iter().map(|&d| d > 0.0).collect();
    let mut keep = wanted.clone();
    for i in 0..n {
        if !wanted[i] {
            continue;
        }
        let before = (i + n - 1) % n; // segment ending at i
        let after = i; // segment starting at i
        let fits = |s: usize, other: usize| {
            let (a, b) = seg(s);
            t[i] + t[other] <= len(sub(b, a)) + EPS
        };
        let ok_before = (!closed && i == 0) || fits(before, before);
        let ok_after = (!closed && i == n - 1) || fits(after, (i + 1) % n);
        keep[i] = ok_before && ok_after;
    }
    for i in 0..n {
        if !keep[i] {
            t[i] = 0.0;
        }
    }
    let filleted = keep.iter().filter(|&&k| k).count();
    let skipped = wanted.iter().filter(|&&w| w).count() - filleted;
    // Walk the segments, emitting [arc at the start vertex,] line.
    let mut pieces: Vec<Piece> = Vec::new();
    let line = |a: P3, b: P3| -> Option<Piece> {
        let l = len(sub(b, a));
        (l > EPS).then(|| (a, mul(add(a, b), 0.5), b, 1.0, l))
    };
    let start_trim = |i: usize| -> P3 {
        let (a, b) = seg(i);
        add(a, mul(unit(sub(b, a)), t[i]))
    };
    let end_trim = |i: usize| -> P3 {
        let (a, b) = seg(i);
        let j = (i + 1) % n;
        sub(b, mul(unit(sub(b, a)), t[j]))
    };
    for s in 0..segs {
        if s > 0 || closed {
            let v = s; // the vertex this segment starts at
            if t[v] > 0.0 {
                let a = end_trim((v + n - 1) % n);
                let b = start_trim(v);
                pieces.push((a, p[v], b, (turn[v] / 2.0).cos(), radius * turn[v]));
            }
        }
        if let Some(l) = line(start_trim(s), end_trim(s)) {
            pieces.push(l);
        }
    }
    if closed && t[0] > 0.0 {
        // Start the closed curve at the end of the seam corner's arc.
        pieces.rotate_left(1);
    }
    Ok(Filleted {
        curve: assemble(&pieces),
        filleted,
        skipped,
    })
}

/// One degree-2 NURBS curve from quadratic pieces, knots at the cumulative lengths.
fn assemble(pieces: &[Piece]) -> NurbsCurve {
    let mut cvs = Vec::new();
    let mut knots = vec![0.0, 0.0];
    let hcv = |q: P3, w: f64, cvs: &mut Vec<f64>| {
        cvs.extend_from_slice(&[q[0] * w, q[1] * w, q[2] * w, w]);
    };
    hcv(pieces[0].0, 1.0, &mut cvs);
    let mut at = 0.0;
    for (_, mid, end, w, l) in pieces {
        hcv(*mid, *w, &mut cvs);
        hcv(*end, 1.0, &mut cvs);
        at += l;
        knots.push(at);
        knots.push(at);
    }
    NurbsCurve {
        order: 3,
        knots,
        cvs,
        rational: pieces.iter().any(|q| (q.3 - 1.0).abs() > 0.0),
    }
}

/// One piece of a polycurve: a line, or an exact circular arc
/// `c + r (cos t e1 + sin t e2)`, `t` in `[0, sweep]` (sweep < pi).
#[derive(Clone, Copy, Debug)]
enum Seg {
    Line {
        a: P3,
        d: P3,
        len: f64,
    },
    Arc {
        c: P3,
        r: f64,
        e1: P3,
        e2: P3,
        sweep: f64,
    },
}

impl Seg {
    fn range(&self) -> f64 {
        match *self {
            Seg::Line { len, .. } => len,
            Seg::Arc { sweep, .. } => sweep,
        }
    }
    fn at(&self, t: f64) -> P3 {
        match *self {
            Seg::Line { a, d, .. } => add(a, mul(d, t)),
            Seg::Arc { c, r, e1, e2, .. } => {
                add(c, add(mul(e1, r * t.cos()), mul(e2, r * t.sin())))
            }
        }
    }
    fn tangent(&self, t: f64) -> P3 {
        match *self {
            Seg::Line { d, .. } => d,
            Seg::Arc { e1, e2, .. } => add(mul(e1, -t.sin()), mul(e2, t.cos())),
        }
    }
    /// The parameter of a point on the piece's line or circle.
    fn param(&self, q: P3) -> f64 {
        match *self {
            Seg::Line { a, d, .. } => dot(sub(q, a), d),
            Seg::Arc { c, e1, e2, .. } => {
                let v = sub(q, c);
                dot(v, e2).atan2(dot(v, e1))
            }
        }
    }
    /// The quadratic piece of `[t0, t1]`.
    fn piece(&self, t0: f64, t1: f64) -> Piece {
        match *self {
            Seg::Line { .. } => {
                let (p, q) = (self.at(t0), self.at(t1));
                (p, mul(add(p, q), 0.5), q, 1.0, t1 - t0)
            }
            Seg::Arc { c, r, e1, e2, .. } => {
                let h = (t1 - t0) / 2.0;
                let m = t0 + h;
                let mid = add(c, mul(add(mul(e1, m.cos()), mul(e2, m.sin())), r / h.cos()));
                (self.at(t0), mid, self.at(t1), h.cos(), r * (t1 - t0))
            }
        }
    }
}

/// The Bezier pieces of a degree-2 curve, each a line or an exact arc, or why not.
fn polycurve_segments(c: &NurbsCurve) -> Result<Vec<Seg>, String> {
    let not_chain = || -> String {
        "only curves made of lines and arcs are filleted yet -- this curve has a \
         free-form piece (not implemented yet)"
            .into()
    };
    let n = c.cvs.len() / 4;
    let k = &c.knots;
    if n < 3 || n.is_multiple_of(2) || k.len() != n + 1 {
        return Err(not_chain());
    }
    for j in 0..n.div_ceil(2) {
        if k[2 * j] != k[2 * j + 1] {
            return Err(not_chain());
        }
    }
    let cv = |i: usize| {
        let h = &c.cvs[4 * i..4 * i + 4];
        ([h[0] / h[3], h[1] / h[3], h[2] / h[3]], h[3])
    };
    let mut out = Vec::new();
    for j in 0..(n - 1) / 2 {
        let ((p0, w0), (p1, w1), (p2, w2)) = (cv(2 * j), cv(2 * j + 1), cv(2 * j + 2));
        let (l0, l1) = (sub(p1, p0), sub(p2, p1));
        let chord = sub(p2, p0);
        let size = len(chord);
        if size <= EPS {
            return Err(not_chain());
        }
        let tol = 1e-9 * size.max(1.0);
        if len(cross(l0, l1)) <= tol * size {
            if dot(l0, l1) < -tol * size {
                return Err(not_chain());
            }
            out.push(Seg::Line {
                a: p0,
                d: unit(chord),
                len: size,
            });
            continue;
        }
        // An arc: isosceles control triangle, standard-form middle weight cos(half sweep).
        let w = w1 / (w0 * w2).sqrt();
        let half = (dot(l0, chord) / (len(l0) * size)).clamp(-1.0, 1.0).acos();
        if (len(l0) - len(l1)).abs() > tol
            || (w - half.cos()).abs() > 1e-9
            || w0 <= 0.0
            || w2 <= 0.0
        {
            return Err(not_chain());
        }
        let r = (size / 2.0) / half.sin();
        let m = mul(add(p0, p2), 0.5);
        let centre = sub(m, mul(unit(sub(p1, m)), r * half.cos()));
        let e1 = unit(sub(p0, centre));
        let nrm = unit(cross(e1, l0));
        out.push(Seg::Arc {
            c: centre,
            r,
            e1,
            e2: cross(nrm, e1),
            sweep: 2.0 * half,
        });
    }
    Ok(out)
}

/// The fillet at the kink from `a` (at its parameter `ta`, the end so far) into `b` (at
/// `tb`): the fillet piece and the new end of `a` / start of `b`, or `Ok(None)` when the
/// radius does not fit, `Err` when the kink is not implemented.
fn kink_fillet(
    a: &Seg,
    ta: f64,
    b: &Seg,
    tb: f64,
    radius: f64,
) -> Result<Option<(Piece, f64, f64)>, String> {
    let v = a.at(ta);
    let (u, w) = (a.tangent(ta), b.tangent(tb));
    let s = cross(u, w);
    if len(s) <= 1e-9 {
        return Ok(None);
    }
    let nrm = unit(s);
    for g in [a, b] {
        if let Seg::Arc { e1, e2, .. } = g {
            if len(cross(cross(*e1, *e2), nrm)) > 1e-9 {
                return Err(
                    "a corner whose pieces are not in one plane is not filleted \
                            (not implemented yet)"
                        .into(),
                );
            }
        }
    }
    // The inside of the turn, on each piece at the kink.
    let (sa, sb) = (cross(nrm, u), cross(nrm, w));
    let centre = match (a, b) {
        (Seg::Line { .. }, Seg::Line { .. }) => {
            let (oa, ob) = (add(v, mul(sa, radius)), add(v, mul(sb, radius)));
            let k = dot(cross(sub(ob, oa), w), nrm) / dot(cross(u, w), nrm);
            add(oa, mul(u, k))
        }
        (Seg::Line { .. }, Seg::Arc { c, .. }) | (Seg::Arc { c, .. }, Seg::Line { .. }) => {
            let (o, d, so) = if matches!(a, Seg::Line { .. }) {
                (add(v, mul(sa, radius)), u, sb)
            } else {
                (add(v, mul(sb, radius)), w, sa)
            };
            let rr = len(sub(add(v, mul(so, radius)), *c));
            // |o + t d - c| = rr, the root nearest the kink.
            let q = sub(o, *c);
            let (bh, cc) = (dot(q, d), dot(q, q) - rr * rr);
            let disc = bh * bh - cc;
            if disc < 0.0 || rr <= EPS {
                return Ok(None);
            }
            let r1 = -bh - disc.sqrt();
            let r2 = -bh + disc.sqrt();
            let t = if r1.abs() < r2.abs() { r1 } else { r2 };
            add(o, mul(d, t))
        }
        (Seg::Arc { .. }, Seg::Arc { .. }) => {
            return Err("a corner between two arcs is not filleted (not implemented yet)".into())
        }
    };
    let foot = |g: &Seg, sdir: P3| -> P3 {
        match *g {
            Seg::Line { .. } => sub(centre, mul(sdir, radius)),
            Seg::Arc { c, r, .. } => add(c, mul(unit(sub(centre, c)), r)),
        }
    };
    let (pa, pb) = (foot(a, sa), foot(b, sb));
    let (na, nb) = (a.param(pa), b.param(pb));
    let e = 1e-9 * a.range().max(b.range()).max(1.0);
    if !(na >= -e && na <= ta + e && nb >= tb - e && nb <= b.range() + e) {
        return Ok(None);
    }
    let (na, nb) = (na.clamp(0.0, ta), nb.clamp(tb, b.range()));
    // The fillet turns with the corner, tangent to both pieces.
    let (ra, rb) = (sub(pa, centre), sub(pb, centre));
    let ok_a = len(sub(cross(nrm, mul(ra, 1.0 / radius)), a.tangent(na))) <= 1e-6;
    let ok_b = len(sub(cross(nrm, mul(rb, 1.0 / radius)), b.tangent(nb))) <= 1e-6;
    if !(ok_a && ok_b) {
        return Ok(None);
    }
    let half = len(cross(ra, rb)).atan2(dot(ra, rb)) / 2.0;
    let mid = add(
        centre,
        mul(unit(add(unit(ra), unit(rb))), radius / half.cos()),
    );
    Ok(Some((
        (pa, mid, pb, half.cos(), radius * 2.0 * half),
        na,
        nb,
    )))
}

/// FilletCorners on a degree-2 chain of lines and arcs (see the module doc).
#[allow(clippy::needless_range_loop)]
fn fillet_polycurve(c: &NurbsCurve, radius: f64) -> Result<Filleted, String> {
    let segs = polycurve_segments(c)?;
    let m = segs.len();
    let closed = len(sub(segs[0].at(0.0), segs[m - 1].at(segs[m - 1].range()))) <= EPS;
    let mut lo = vec![0.0f64; m];
    let mut hi: Vec<f64> = segs.iter().map(|s| s.range()).collect();
    let mut fillet: Vec<Option<Piece>> = vec![None; m];
    let (mut filleted, mut skipped) = (0, 0);
    let kinks = if closed { m } else { m - 1 };
    for j in 0..kinks {
        let (ia, ib) = (j, (j + 1) % m);
        let (a, b) = (&segs[ia], &segs[ib]);
        let corner = len(cross(a.tangent(a.range()), b.tangent(0.0))) > 1e-9;
        if !corner {
            continue;
        }
        match kink_fillet(a, a.range(), b, 0.0, radius)? {
            Some((piece, na, nb)) if na >= lo[ia] - EPS && nb <= hi[ib] + EPS => {
                hi[ia] = na.max(lo[ia]);
                lo[ib] = nb.min(hi[ib]);
                fillet[j] = Some(piece);
                filleted += 1;
            }
            _ => skipped += 1,
        }
    }
    let mut pieces: Vec<Piece> = Vec::new();
    for i in 0..m {
        if hi[i] - lo[i] > EPS {
            pieces.push(segs[i].piece(lo[i], hi[i]));
        }
        if let Some(f) = fillet[i] {
            pieces.push(f);
        }
    }
    Ok(Filleted {
        curve: assemble(&pieces),
        filleted,
        skipped,
    })
}

/// The row-major rigid transform carrying frame `s` ([origin, x, y, z]) onto frame `t`.
pub(super) fn frame_to_frame(s: &[P3; 4], t: &[P3; 4]) -> [f64; 16] {
    let mut m = [0.0; 16];
    for r in 0..3 {
        for c in 0..3 {
            m[4 * r + c] = (1..4).map(|i| t[i][r] * s[i][c]).sum();
        }
    }
    for r in 0..3 {
        let rs: f64 = (0..3).map(|c| m[4 * r + c] * s[0][c]).sum();
        m[4 * r + 3] = t[0][r] - rs;
    }
    m[15] = 1.0;
    m
}

/// A closed planar curve's plane: (a point on it, unit normal), or why not.
pub(super) fn curve_plane(c: &NurbsCurve) -> Result<(P3, P3), String> {
    if !super::closed_planar(c) {
        return Err("not a closed planar curve".into());
    }
    let p: Vec<P3> = c
        .cvs
        .chunks_exact(4)
        .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
        .collect();
    // Newell's normal of the control polygon (planar, so exact up to rounding).
    let mut n = [0.0; 3];
    for i in 0..p.len() {
        let (a, b) = (p[i], p[(i + 1) % p.len()]);
        n[0] += (a[1] - b[1]) * (a[2] + b[2]);
        n[1] += (a[2] - b[2]) * (a[0] + b[0]);
        n[2] += (a[0] - b[0]) * (a[1] + b[1]);
    }
    if len(n) <= EPS {
        return Err("the curve encloses no area".into());
    }
    Ok((p[0], unit(n)))
}

fn world(name: &str) -> Option<[P3; 4]> {
    super::cplane::WORLD
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, f)| *f)
}

impl App {
    /// Starts one of this module's commands by name.
    pub(super) fn shapec_command(&mut self, word: &str) -> Option<Changed> {
        let name = *NAMES.iter().find(|n| n.eq_ignore_ascii_case(word))?;
        self.hud.cmd.set_last(name);
        // BlendSrf runs the Patch flow in LoopFill
        // mode with its own prompts; a plain Patch run clears the flag.
        let name = if name == "BlendSrf" {
            self.shapec_sticky.patch.method = 1;
            self.shapec_sticky.patch.blend_srf = true;
            "Patch"
        } else {
            if name == "Patch" {
                self.shapec_sticky.patch.blend_srf = false;
            }
            name
        };
        if let Err(e) = self.ensure_authority() {
            self.hud.cmd.message(format!("{name}: {e}"));
            return Some(quiet());
        }
        if name == "ShowDirOff" {
            return Some(self.showdir_off());
        }
        if name == "ShowEdgesOff" {
            return Some(self.show_edges_off());
        }
        if name == "ThicknessAnalysisOff" {
            return Some(self.thickness_off());
        }
        if name == "DraftAngleAnalysisOff" {
            return Some(self.draft_angle_off());
        }
        if name == "EMapOff" {
            return Some(self.emap_off());
        }
        if name == "CurvatureGraphOff" {
            return Some(self.curv_graph_off());
        }
        let picked = self.selection_names();
        if name == "ShowKnots" && !picked.is_empty() {
            let msg = self.show_knots_add(&picked);
            return Some(self.shapec_end(msg, false));
        }
        if name == "CurvatureGraph" && !picked.is_empty() {
            let msg = self.curv_graph_add(&picked);
            return Some(self.shapec_end(msg, false));
        }
        if picks_then_runs(name) && !picked.is_empty() {
            return Some(self.shapec_run_picked(name, &picked));
        }
        if name == "ShowDir" && !picked.is_empty() {
            let msg = self.showdir_add(&picked);
            return Some(self.shapec_end(msg, false));
        }
        if name == "ShowEdges" && !picked.is_empty() {
            let msg = self.show_edges_add(&picked);
            return Some(self.shapec_end(msg, false));
        }
        if name == "SimplifyCrv" && !picked.is_empty() {
            return Some(self.shapec_simplify(picked));
        }
        if name == "IntersectSelf" && !picked.is_empty() {
            return Some(self.intersect_self_run(picked));
        }
        if name == "LineThroughPt" && !picked.is_empty() {
            return Some(self.shapec_line_through(picked));
        }
        if let Some(c) = self.cliplight_begin(name, &picked) {
            return Some(c);
        }
        if super::step_cmds::is_step(name) {
            return Some(self.step_begin(name, picked));
        }
        let mut solid = None;
        let stage = if srf_cmd(name) {
            Stage::Srf
        } else if name == "RoundHole" || hole_cmd(name) {
            if picked.len() == 1 {
                solid = picked.first().cloned();
                if name == "RoundHole" {
                    Stage::Centre
                } else {
                    Stage::Hole
                }
            } else {
                Stage::Solid
            }
        } else if picked.is_empty() || name == "NetworkSrf" || name == "Patch" {
            Stage::Objects
        } else {
            match name {
                "FilletCorners" => Stage::Radius,
                "RemapCPlane" => Stage::Target,
                "FitCrv" | "RebuildCrvNonUniform" | "Convert" => Stage::Fit,
                "CutPlane" => Stage::Cut,
                _ => Stage::Solid,
            }
        };
        // Patch: edge parts selected before the command seed the picked
        // edges (used by Method=LoopFill/Square; the method may be typed
        // after the command starts).
        let edges_seed: Vec<(String, u32)> = if name == "Patch" {
            let mut v: Vec<(String, u32)> = Vec::new();
            for p in &self.sel_parts {
                if p.1 == narwhal_host_select::PartKind::Edge {
                    let id = hd::Id(p.0.to_le_bytes());
                    if let Some(o) = self.scene.doc.objects.iter().find(|o| o.id == id.0) {
                        let s = o.id_string();
                        if !v.contains(&(s.clone(), p.2)) {
                            v.push((s, p.2));
                        }
                    }
                }
            }
            v
        } else {
            Vec::new()
        };
        self.shapec = Some(Running {
            name,
            stage,
            picked,
            edges: edges_seed,
            edit_target: None,
            source: self.scene.camera().cplane,
            copy: false,
            solid,
            drilled: Vec::new(),
            hole: Default::default(),
            srf: Vec::new(),
            vh: None,
            tolerance: None,
            cut: None,
            cut3: None,
            fin: Default::default(),
            along: Default::default(),
            step: Default::default(),
        });
        if self
            .shapec
            .as_ref()
            .is_some_and(|r| matches!(r.stage, Stage::Solid | Stage::Srf))
        {
            // The preselection are the hole curves; the solid is picked next.
            self.scene.selected.clear();
        }
        self.shapec_ask();
        Some(quiet())
    }

    pub(super) fn shapec_ask(&mut self) {
        let Some(r) = &self.shapec else { return };
        let text = match (r.name, &r.stage) {
            (super::fit_crv_to_srf::CMD, stage) => {
                let options = &self.shapec_sticky.step.to_surface;
                super::fit_crv_to_srf::prompt(
                    stage == &Stage::Objects,
                    options,
                    self.model_tolerance(),
                )
            }
            (n, Stage::Objects) if super::step_cmds::is_step(n) => {
                super::step_cmds::objects_prompt(n, &self.shapec_sticky.step)
            }
            (n, Stage::Step) => super::step_cmds::prompt(n, &r.step, &self.shapec_sticky.step),
            ("ExtrudeCrvAlongCrv", Stage::Objects) => format!(
                "Select curves to extrude {}. Press Enter when done",
                super::crv_along::options(&self.shapec_sticky.along)
            ),
            // OURS wording of help CutPlane step 1 ("Select the objects that the cutting
            // planes will pass through and press Enter").
            ("CutPlane", Stage::Objects) => {
                "Select objects for the cutting planes. Press Enter when done".to_string()
            }
            ("FilletCorners", Stage::Objects) => {
                "Select polylines to fillet. Press Enter when done".to_string()
            }
            ("RemapCPlane", Stage::Objects) => {
                "Select objects to remap. Press Enter when done".to_string()
            }
            ("ShowDir", Stage::Objects) => super::dir::SHOW_PROMPT.to_string(),
            ("ShowEdges", Stage::Objects) => format!(
                "Select surfaces, polysurfaces, solids or meshes for edge display {}. \
                 Press Enter when done",
                self.show_edges_options()
            ),
            (n @ ("ZoomNaked" | "ZoomNonManifold"), Stage::Objects) => {
                super::zoom_edges::prompt(n).to_string()
            }
            ("DraftAngleAnalysis", Stage::Objects) => self.draft_angle_prompt(),
            ("EMap", Stage::Objects) => super::emap::PROMPT.to_string(),
            ("ThicknessAnalysis", Stage::Objects) => self.thickness_prompt(),
            ("NetworkSrf", Stage::Objects) if r.picked.is_empty() => {
                super::netsrf::PROMPT_PICK.to_string()
            }
            ("NetworkSrf", Stage::Objects) => super::netsrf::PROMPT_GO.to_string(),
            ("Patch", Stage::Objects) => super::patch::prompt(
                &self.shapec_sticky.patch,
                r.picked.is_empty() && r.edges.is_empty(),
                r.edges.len(),
            ),
            // OURS: the prompt wording.
            ("ShowKnots", Stage::Objects) => {
                "Select curves to show knots ( Off ). Press Enter when done".to_string()
            }
            ("CurvatureGraph", Stage::Objects) => format!(
                "Select curves for the curvature graph {}. Press Enter when done",
                self.curv_graph_options()
            ),
            ("LineThroughPt", Stage::Objects) => {
                "Select point objects to fit a line through. Press Enter when done".to_string()
            }
            ("ExtractCurvatureGraph", Stage::Objects) => {
                "Select curves with the curvature graph on. Press Enter when done".to_string()
            }
            ("CreateUVCrv", Stage::Objects) => {
                "Select a surface ( SubCrv ). Press Enter when done".to_string()
            }
            ("SimplifyCrv", Stage::Objects) => {
                "Select curves to simplify ( SubCrv ). Press Enter when done".to_string()
            }
            ("FitCrv", Stage::Objects) => format!(
                "Select curves to fit {}. Press Enter when done",
                self.fit_options(r)
            ),
            (_, Stage::Cut) if r.cut3.is_some() => match r.cut3.as_ref().map_or(0, |v| v.len()) {
                0 => "Start of edge. Press Enter when done".to_string(),
                1 => "End of edge".to_string(),
                _ => "Width. Pick a point or type the width".to_string(),
            },
            (_, Stage::Cut) if r.cut.is_none() => {
                "Start of cut plane ( 3Point ). Press Enter when done".to_string()
            }
            (_, Stage::Cut) => "End of cut plane".to_string(),
            ("Convert", Stage::Objects) => format!(
                "Select curves to convert {}. Press Enter when done",
                self.convert_options(r)
            ),
            ("Convert", Stage::Fit) => format!(
                "Convert options {}. Press Enter to convert:",
                self.convert_options(r)
            ),
            ("RebuildCrvNonUniform", Stage::Objects) => format!(
                "Select curves to rebuild {}. Press Enter when done",
                self.nonuniform_options(r)
            ),
            ("RebuildCrvNonUniform", Stage::Fit) => format!(
                "Rebuild options {}. Press Enter to rebuild:",
                self.nonuniform_options(r)
            ),
            (_, Stage::Fit) => format!("Fit options {}. Press Enter to fit:", self.fit_options(r)),
            ("Boss", Stage::Objects) => format!(
                "Select closed planar curves for the bosses {}. Press Enter when done",
                super::boss::options(&self.shapec_sticky.boss)
            ),
            ("Boss", Stage::Solid) => format!(
                "Select the boundary solid {}",
                super::boss::options(&self.shapec_sticky.boss)
            ),
            ("Fin", Stage::Objects) => {
                "Select curves on a surface for the fins. Press Enter when done".to_string()
            }
            ("Fin", Stage::Solid) => "Select the surface the curves lie on".to_string(),
            ("OffsetCrvOnSrf", Stage::Objects) => {
                "Select curves on a surface to offset. Press Enter when done".to_string()
            }
            ("OffsetCrvOnSrf", Stage::Solid) => "Select the surface the curves lie on".to_string(),
            ("OffsetCrvOnSrf", Stage::Height) => {
                super::offset_on_srf::prompt(&self.shapec_sticky.offset_srf)
            }
            (_, Stage::Height) => super::fin::flow_prompt(&r.fin, &self.shapec_sticky.fin),
            ("IntersectSelf", Stage::Objects) => {
                "Select curves to intersect with themselves. Press Enter when done".to_string()
            }
            ("MatchProperties", Stage::Objects) => format!(
                "Select objects to change {}. Press Enter when done",
                super::match_props::options(&self.shapec_sticky.matchp)
            ),
            ("ApplyMeshUVN", Stage::Objects) => format!(
                "Select meshes and points to wrap {}. Press Enter when done",
                super::apply_mesh_uvn::options(&self.shapec_sticky.uvn)
            ),
            ("ApplyMeshUVN", Stage::Solid) => format!(
                "Select the target surface {}",
                super::apply_mesh_uvn::options(&self.shapec_sticky.uvn)
            ),
            // MEASURED commands/matchannotation.htm: the two steps; OURS: the wording.
            ("MatchAnnotation", Stage::Objects) => {
                "Select annotations to change. Press Enter when done".to_string()
            }
            ("MatchAnnotation", Stage::Solid) => "Select the annotation to match".to_string(),
            ("MatchProperties", Stage::Solid) => format!(
                "Select the object to match {}",
                super::match_props::options(&self.shapec_sticky.matchp)
            ),
            (_, Stage::Objects) => {
                "Select closed planar curves for the holes. Press Enter when done".to_string()
            }
            (_, Stage::Radius) => format!("Fillet radius <{}>:", py_g(self.shapec_sticky.radius)),
            (_, Stage::Target) => format!(
                "Click in the viewport whose CPlane is the target, or type a named CPlane \
                 ( Copy={}  Top  Bottom  Front  Back  Left  Right ):",
                if r.copy { "Yes" } else { "No" }
            ),
            ("ExtrudeCrvAlongCrv", Stage::Solid | Stage::Along) if r.along.prompt().is_some() => {
                r.along.prompt().unwrap_or_default().to_string()
            }
            (_, Stage::Along) => String::new(),
            ("ExtrudeCrvAlongCrv", Stage::Solid) => format!(
                "Select path curve near the end to start from {}",
                super::crv_along::options(&self.shapec_sticky.along)
            ),
            ("RoundHole", Stage::Solid) => "Select the solid to drill".to_string(),
            ("Patch", Stage::Solid) => super::patch::START_PROMPT.to_string(),
            (n, Stage::Solid) if hole_cmd(n) => "Select the solid with the hole".to_string(),
            (n, Stage::Hole) => super::move_hole::prompt(n, &r.hole),
            (_, Stage::Srf) if r.vh.is_some() => {
                r.vh.as_ref().map(|h| h.prompt()).unwrap_or_default()
            }
            (n, Stage::Srf) => super::srf_fillet::prompt(n, r.srf.len(), &self.shapec_sticky.srf),
            (_, Stage::Solid) => "Select the solid to cut".to_string(),
            (_, Stage::Centre) => super::round_hole::prompt(&self.roundh_sticky, r.drilled.len()),
            (_, Stage::Depth) => match self.shapec_sticky.depth {
                Some(d) => format!(
                    "Depth point or depth <{}>. Type Through to cut through:",
                    py_g(d)
                ),
                None => "Depth point or depth. Press Enter to cut through:".to_string(),
            },
        };
        self.post_ask(text);
        // The Patch/BlendSrf tool window (if any) follows the same prompt.
        self.sync_patch_tool();
    }

    fn convert_options(&self, r: &Running) -> String {
        let tolerance = r.tolerance.unwrap_or_else(|| self.fit_tolerance());
        super::convert::options(&self.shapec_sticky.convert, tolerance)
    }

    /// One Convert option line, then the prompt again.
    fn shapec_convert_option(&mut self, word: &str) -> Changed {
        let Some(r) = self.shapec.as_mut() else {
            return Changed::default();
        };
        if let Err(e) =
            super::convert::set_option(word, &mut self.shapec_sticky.convert, &mut r.tolerance)
        {
            self.hud.cmd.message(format!("Convert: {e}"));
        }
        self.shapec_ask();
        quiet()
    }

    /// Convert on the picked curves, ending the command.
    fn shapec_convert(&mut self) -> Changed {
        let Some(r) = &self.shapec else {
            return Changed::default();
        };
        let picked = r.picked.clone();
        let tolerance = r.tolerance.unwrap_or_else(|| self.fit_tolerance());
        match self.convert_curves(&picked, self.shapec_sticky.convert, tolerance) {
            Ok(lines) => {
                for l in lines {
                    self.hud.cmd.message(l);
                }
                self.shapec_end(String::new(), true)
            }
            Err(e) => self.shapec_end(format!("Convert: {e}; nothing changed"), false),
        }
    }

    fn fit_options(&self, r: &Running) -> String {
        let tolerance = r.tolerance.unwrap_or_else(|| self.fit_tolerance());
        let angle = self.fit_angle(&self.shapec_sticky.fit);
        super::fit_crv::options(&self.shapec_sticky.fit, tolerance, angle)
    }

    /// One FitCrv option line, then the prompt again.
    fn shapec_fit_option(&mut self, word: &str) -> Changed {
        let Some(r) = self.shapec.as_mut() else {
            return Changed::default();
        };
        if let Err(e) =
            super::fit_crv::set_option(word, &mut self.shapec_sticky.fit, &mut r.tolerance)
        {
            self.hud.cmd.message(format!("FitCrv: {e}"));
        }
        self.shapec_ask();
        quiet()
    }

    /// Fits the picked curves, ending the command.
    fn shapec_fit(&mut self) -> Changed {
        let Some(r) = &self.shapec else {
            return Changed::default();
        };
        let picked = r.picked.clone();
        let tolerance = r.tolerance.unwrap_or_else(|| self.fit_tolerance());
        match self.fit_curves(&picked, self.shapec_sticky.fit, tolerance) {
            Ok(lines) => {
                for l in lines {
                    self.hud.cmd.message(l);
                }
                self.shapec_end(String::new(), true)
            }
            Err(e) => self.shapec_end(format!("FitCrv: {e}; nothing changed"), false),
        }
    }

    fn nonuniform_options(&self, r: &Running) -> String {
        let tolerance = r.tolerance.unwrap_or_else(|| self.fit_tolerance());
        super::rebuild_nonuniform::options(&self.shapec_sticky.nonuniform, tolerance)
    }

    /// One RebuildCrvNonUniform option line, then the prompt again.
    fn shapec_nonuniform_option(&mut self, word: &str) -> Changed {
        let Some(r) = self.shapec.as_mut() else {
            return Changed::default();
        };
        if let Err(e) = super::rebuild_nonuniform::set_option(
            word,
            &mut self.shapec_sticky.nonuniform,
            &mut r.tolerance,
        ) {
            self.hud.cmd.message(format!("RebuildCrvNonUniform: {e}"));
        }
        self.shapec_ask();
        quiet()
    }

    /// Rebuilds the picked curves, ending the command.
    fn shapec_nonuniform(&mut self) -> Changed {
        let Some(r) = &self.shapec else {
            return Changed::default();
        };
        let picked = r.picked.clone();
        let tolerance = r.tolerance.unwrap_or_else(|| self.fit_tolerance());
        match self.rebuild_nonuniform(&picked, self.shapec_sticky.nonuniform, tolerance) {
            Ok(lines) => {
                for l in lines {
                    self.hud.cmd.message(l);
                }
                self.shapec_end(String::new(), true)
            }
            Err(e) => self.shapec_end(format!("RebuildCrvNonUniform: {e}; nothing changed"), false),
        }
    }

    /// Starts `name` at its first step with nothing picked (a preselection is used by the caller).
    pub(super) fn step_begin_for(&mut self, name: &'static str) {
        let _ = self.step_begin(name, Vec::new());
    }

    /// ArraySrf / Bounce / ApplyCrv / FitCurveToSurface (objects first, a preselection taken) or ContinueCurve /
    /// MoveCrv / RevolvedHole / FilletSrfToRail (their curve step first) or FilletSrfCrv (`step_cmds`).
    fn step_begin(&mut self, name: &'static str, picked: Vec<String>) -> Changed {
        let takes_objects = super::step_cmds::takes_objects(name);
        let stage = if takes_objects && picked.is_empty() {
            Stage::Objects
        } else {
            Stage::Step
        };
        // RevolvedHole takes ONE preselected curve as its profile.
        let profile = match &picked[..] {
            [one] if name == "RevolvedHole" || name == "PlaceHole" => Some(one.clone()),
            _ => None,
        };
        let mut step = super::step_cmds::State::default();
        step.ask = super::step_cmds::first_ask(name);
        // ClippingPlane's drawing mode lasts one run.
        self.shapec_sticky.step.clip_mode = Default::default();
        self.shapec = Some(Running {
            name,
            stage,
            picked: if takes_objects { picked } else { Vec::new() },
            edges: Vec::new(),
            edit_target: None,
            source: self.scene.camera().cplane,
            copy: false,
            solid: None,
            drilled: Vec::new(),
            hole: Default::default(),
            srf: Vec::new(),
            vh: None,
            tolerance: None,
            cut: None,
            cut3: None,
            fin: Default::default(),
            along: Default::default(),
            step,
        });
        // The surface is picked next: what was selected is taken.
        let surface = super::step_cmds::first_ask(name) == super::step_cmds::Ask::Surface;
        if !takes_objects || surface {
            self.scene.selected.clear();
        }
        if let Some(id) = profile {
            return self.step_input(&id);
        }
        self.shapec_ask();
        quiet()
    }

    pub(super) fn shapec_end(&mut self, msg: String, changed: bool) -> Changed {
        self.shapec = None;
        self.shapec_layer = None;
        if !msg.is_empty() {
            self.hud.cmd.message(msg);
        }
        self.sync();
        if changed {
            edited()
        } else {
            quiet()
        }
    }

    /// ExtractCurvatureGraph / CreateUVCrv on the picked objects, ending the command.
    fn shapec_run_picked(&mut self, name: &str, picked: &[String]) -> Changed {
        if name == "ThicknessAnalysis" {
            let msg = self.thickness_add(picked);
            let mut changed = self.shapec_end(msg, false);
            changed.upload = true;
            return changed;
        }
        if name == "DraftAngleAnalysis" {
            let msg = self.draft_angle_add(picked);
            // Display only: the faces are uploaded again, no geometry changes.
            let mut changed = self.shapec_end(msg, false);
            changed.upload = true;
            return changed;
        }
        if name == "EMap" {
            let msg = self.emap_add(picked);
            let mut changed = self.shapec_end(msg, false);
            changed.upload = true;
            return changed;
        }
        if name == "ZoomNaked" || name == "ZoomNonManifold" {
            let msg = self.zoom_edges(name, picked).unwrap_or_else(|e| e);
            return self.shapec_end(msg, false);
        }
        let done = if name == "CreateUVCrv" {
            self.create_uv_crv(picked)
        } else {
            self.extract_curvature_graph(picked)
        };
        match done {
            Ok(msg) => self.shapec_end(msg, true),
            Err(e) => self.shapec_end(e, false),
        }
    }

    /// CutPlane: a line start, or its end (one cutting plane; the prompts repeat).
    fn shapec_cut_point(&mut self, p: P3) -> Changed {
        let Some(r) = self.shapec.as_mut() else {
            return Changed::default();
        };
        if let Some(pts) = r.cut3.as_mut() {
            if pts.len() < 2 {
                pts.push(p);
                self.shapec_ask();
                return quiet();
            }
            let (a, b) = (pts[0], pts[1]);
            pts.clear();
            let w = super::cut_plane::three_point_width(a, b, p);
            return self.shapec_cut3_make(a, b, w);
        }
        let Some(start) = r.cut.take() else {
            r.cut = Some(p);
            self.shapec_ask();
            return quiet();
        };
        let picked = r.picked.clone();
        let made = self.cut_plane_make(&picked, start, p);
        let ok = made.is_ok();
        self.hud
            .cmd
            .message(made.unwrap_or_else(|e| format!("CutPlane: {e}")));
        self.shapec_ask();
        if ok {
            edited()
        } else {
            quiet()
        }
    }

    /// CutPlane 3Point: the rectangle on edge `a`-`b` with width vector `w` (or why not).
    fn shapec_cut3_make(&mut self, a: P3, b: P3, w: Result<P3, String>) -> Changed {
        let made = w
            .and_then(|w| super::cut_plane::three_point_rectangle(a, b, w))
            .and_then(|c| self.cut_plane_add(c));
        let ok = made.is_ok();
        self.hud
            .cmd
            .message(made.unwrap_or_else(|e| format!("CutPlane: {e}")));
        self.shapec_ask();
        if ok {
            edited()
        } else {
            quiet()
        }
    }

    pub(super) fn shapec_cancel(&mut self) -> Changed {
        let name = self.shapec.as_ref().map_or("", |r| r.name);
        self.shapec_end(format!("{name} cancelled"), false)
    }

    /// The kind of input the running command takes (clicks route by it).
    pub(super) fn shapec_step_kind(&self) -> Option<StepKind> {
        Some(match self.shapec.as_ref()?.stage {
            Stage::Step => super::step_cmds::kind(&self.shapec.as_ref()?.step.ask),
            Stage::Objects => StepKind::ObjectsMulti,
            Stage::Solid => StepKind::Objects,
            Stage::Depth | Stage::Centre | Stage::Hole | Stage::Srf | Stage::Cut | Stage::Along => {
                StepKind::Point
            }
            Stage::Height if !matches!(self.shapec.as_ref()?.fin, super::fin::Flow::Height) => {
                StepKind::Point
            }
            Stage::Radius | Stage::Height => StepKind::Distance,
            Stage::Target | Stage::Fit => StepKind::Name,
        })
    }

    pub(super) fn shapec_input(&mut self, line: &str) -> Changed {
        let Some(r) = self.shapec.as_mut() else {
            return Changed::default();
        };
        let word = line.trim();
        let name = r.name;
        match r.stage.clone() {
            Stage::Objects => {
                if name == "CreateUVCrv" && word.eq_ignore_ascii_case("SubCrv") {
                    self.hud
                        .cmd
                        .message("CreateUVCrv: SubCrv is not implemented yet");
                    self.shapec_ask();
                    return quiet();
                }
                if name == "SimplifyCrv" && word.eq_ignore_ascii_case("SubCrv") {
                    self.hud
                        .cmd
                        .message("SimplifyCrv: SubCrv is not implemented yet");
                    self.shapec_ask();
                    return quiet();
                }
                if !word.is_empty() && name == "ShowEdges" {
                    if let Err(e) = self.show_edges_option(word) {
                        self.hud.cmd.message(e);
                    }
                    self.shapec_ask();
                    return quiet();
                }
                if !word.is_empty() && name == "EMap" {
                    match self.emap_option(word) {
                        Ok(true) => {
                            self.shapec_end(String::new(), false);
                            return self.emap_off();
                        }
                        Ok(false) => {}
                        Err(e) => self.hud.cmd.message(e),
                    }
                    self.shapec_ask();
                    return quiet();
                }
                if !word.is_empty() && name == "ThicknessAnalysis" {
                    match self.thickness_option(word) {
                        Ok(true) => {
                            self.shapec_end(String::new(), false);
                            return self.thickness_off();
                        }
                        Ok(false) => {}
                        Err(e) => self.hud.cmd.message(e),
                    }
                    self.shapec_ask();
                    return quiet();
                }
                if !word.is_empty() && name == "DraftAngleAnalysis" {
                    if let Err(e) = self.draft_angle_option(word) {
                        self.hud.cmd.message(e);
                    }
                    self.shapec_ask();
                    return quiet();
                }
                if name == "ShowKnots" && word.eq_ignore_ascii_case("Off") {
                    let msg = self.show_knots_off();
                    return self.shapec_end(msg, false);
                }
                if !word.is_empty() && name == "CurvatureGraph" {
                    if let Err(e) = self.curv_graph_option(word) {
                        self.hud.cmd.message(e);
                    }
                    self.shapec_ask();
                    return quiet();
                }
                if !word.is_empty() && name == "ExtrudeCrvAlongCrv" {
                    let run = &mut self.shapec.as_mut().expect("running").along;
                    if let Err(e) =
                        super::crv_along::option(word, &mut self.shapec_sticky.along, run)
                    {
                        self.hud.cmd.message(e);
                    }
                    self.shapec_ask();
                    return quiet();
                }
                if !word.is_empty() && super::step_cmds::is_step(name) {
                    let ask = r.step.ask.clone();
                    let msg = match super::step_cmds::option(
                        name,
                        &ask,
                        word,
                        &mut self.shapec_sticky.step,
                    ) {
                        Ok(true) => String::new(),
                        Ok(false) => format!("{name}: pick objects, then Enter"),
                        Err(e) => e,
                    };
                    if !msg.is_empty() {
                        self.hud.cmd.message(msg);
                    }
                    self.shapec_ask();
                    return quiet();
                }
                if !word.is_empty() && name == "FitCrv" {
                    return self.shapec_fit_option(word);
                }
                if !word.is_empty() && name == "RebuildCrvNonUniform" {
                    return self.shapec_nonuniform_option(word);
                }
                if !word.is_empty() && name == "Convert" {
                    return self.shapec_convert_option(word);
                }
                if !word.is_empty() && matches!(name, "Boss" | "MatchProperties" | "ApplyMeshUVN") {
                    return self.shapec_own_option(name, word);
                }
                if name == "Patch" && !word.is_empty() {
                    if let Err(e) = super::patch::option(word, &mut self.shapec_sticky.patch) {
                        self.hud.cmd.message(e);
                    }
                    self.shapec_ask();
                    self.sync_patch_tool();
                    return quiet();
                }
                if name == "NetworkSrf" && !word.is_empty() {
                    if let Err(e) = super::netsrf::option(word) {
                        self.hud.cmd.message(e);
                    }
                    self.shapec_ask();
                    return quiet();
                }
                if !word.is_empty() {
                    self.hud
                        .cmd
                        .message(format!("{name}: pick objects, then Enter"));
                    self.shapec_ask();
                    return quiet();
                }
                // With the analysis already shown, Enter alone applies new options to it.
                let reapply = (name == "DraftAngleAnalysis" && self.draft_angle.on())
                    || (name == "ThicknessAnalysis"
                        && self.draft_angle.thickness
                        && !self.draft_angle.ids.is_empty());
                if r.picked.is_empty() && r.edges.is_empty() && !reapply {
                    return self.shapec_end(format!("{name}: nothing selected"), false);
                }
                if name == "DisableClippingPlane" {
                    let picked = r.picked.clone();
                    return self.disable_clipping_planes(picked);
                }
                if name == super::cliplight::CLIP_OBJECTS {
                    let picked = r.picked.clone();
                    return self.clip_objects_picked(picked);
                }
                if super::step_cmds::is_step(name) {
                    r.stage = Stage::Step;
                    r.step.ask = super::step_cmds::first_ask(name);
                    if r.step.ask == super::step_cmds::Ask::Surface {
                        self.scene.selected.clear();
                    }
                    self.shapec_ask();
                    return quiet();
                }
                if name == "SimplifyCrv" {
                    let picked = r.picked.clone();
                    return self.shapec_simplify(picked);
                }
                if name == "LineThroughPt" {
                    let picked = r.picked.clone();
                    return self.shapec_line_through(picked);
                }
                if name == "Patch" && self.shapec_sticky.patch.start {
                    // StartingSurface=Yes: the starting surface is picked on its own.
                    r.stage = Stage::Solid;
                    self.scene.selected.clear();
                    self.shapec_ask();
                    return quiet();
                }
                if name == "Patch" {
                    let picked = r.picked.clone();
                    let edges = r.edges.clone();
                    return self.patch_run(picked, None, edges);
                }
                if name == "NetworkSrf" {
                    let picked = r.picked.clone();
                    return self.netsrf_run(picked);
                }
                if name == "IntersectSelf" {
                    let picked = r.picked.clone();
                    return self.intersect_self_run(picked);
                }
                if name == "ShowKnots" {
                    let picked = r.picked.clone();
                    let msg = self.show_knots_add(&picked);
                    return self.shapec_end(msg, false);
                }
                if name == "CurvatureGraph" {
                    let picked = r.picked.clone();
                    let msg = self.curv_graph_add(&picked);
                    return self.shapec_end(msg, false);
                }
                if picks_then_runs(name) {
                    let picked = r.picked.clone();
                    return self.shapec_run_picked(name, &picked);
                }
                if name == "ShowDir" {
                    let picked = r.picked.clone();
                    let msg = self.showdir_add(&picked);
                    return self.shapec_end(msg, false);
                }
                if name == "ShowEdges" {
                    let picked = r.picked.clone();
                    let msg = self.show_edges_add(&picked);
                    return self.shapec_end(msg, false);
                }
                r.stage = match name {
                    "FilletCorners" => Stage::Radius,
                    "RemapCPlane" => Stage::Target,
                    "FitCrv" | "RebuildCrvNonUniform" | "Convert" => Stage::Fit,
                    "CutPlane" => Stage::Cut,
                    _ => Stage::Solid,
                };
                if r.stage == Stage::Solid {
                    self.scene.selected.clear();
                }
                self.shapec_ask();
                quiet()
            }
            Stage::Step => self.step_input(word),
            Stage::Radius => {
                let radius = if word.is_empty() {
                    self.shapec_sticky.radius
                } else {
                    match word.parse::<f64>() {
                        Ok(v) if v.is_finite() && v > 0.0 => v,
                        _ => {
                            self.hud.cmd.message("Radius must be a positive number");
                            self.shapec_ask();
                            return quiet();
                        }
                    }
                };
                self.shapec_sticky.radius = radius;
                self.shapec_fillet(radius)
            }
            Stage::Target => {
                if word.eq_ignore_ascii_case("Copy") {
                    r.copy = !r.copy;
                    self.shapec_ask();
                    return quiet();
                }
                if word.is_empty() {
                    return self.shapec_end(format!("{name} cancelled"), false);
                }
                let frame = world(word).or_else(|| {
                    let a = self.history.authority.as_ref()?;
                    a.doc
                        .named_cplanes()
                        .iter()
                        .find(|p| p.name == word)
                        .map(|p| [p.origin, p.x_axis, p.y_axis, cross(p.x_axis, p.y_axis)])
                });
                match frame {
                    Some(f) => self.shapec_remap(f),
                    None => {
                        self.hud
                            .cmd
                            .message(format!("{name}: no CPlane named {word:?}"));
                        self.shapec_ask();
                        quiet()
                    }
                }
            }
            Stage::Fit => {
                if name == "RebuildCrvNonUniform" {
                    return if word.is_empty() {
                        self.shapec_nonuniform()
                    } else {
                        self.shapec_nonuniform_option(word)
                    };
                }
                if name == "Convert" {
                    return if word.is_empty() {
                        self.shapec_convert()
                    } else {
                        self.shapec_convert_option(word)
                    };
                }
                if word.is_empty() {
                    self.shapec_fit()
                } else {
                    self.shapec_fit_option(word)
                }
            }
            Stage::Cut => {
                if word.is_empty() {
                    return self.shapec_end(String::new(), false);
                }
                if word.eq_ignore_ascii_case("3Point") {
                    if let Some(r) = self.shapec.as_mut() {
                        r.cut = None;
                        r.cut3 = Some(Vec::new());
                    }
                    self.shapec_ask();
                    return quiet();
                }
                let width_of = self
                    .shapec
                    .as_ref()
                    .and_then(|r| r.cut3.as_ref())
                    .filter(|v| v.len() == 2)
                    .map(|v| (v[0], v[1]));
                if let (Some((a, b)), Ok(w)) = (width_of, word.parse::<f64>()) {
                    if let Some(v) = self.shapec.as_mut().and_then(|r| r.cut3.as_mut()) {
                        v.clear();
                    }
                    let normal = self.scene.camera().cplane[3];
                    let wv = super::cut_plane::typed_width(a, b, normal, w);
                    return self.shapec_cut3_make(a, b, wv);
                }
                match super::round_hole::typed_point(word) {
                    Some(p) => self.shapec_cut_point(p),
                    None => {
                        self.hud
                            .cmd
                            .message(format!("CutPlane: {word}: type a point, as 1,2,0"));
                        self.shapec_ask();
                        quiet()
                    }
                }
            }
            Stage::Solid if name == "ExtrudeCrvAlongCrv" => {
                if word.is_empty() {
                    return self.shapec_end(format!("{name} cancelled"), false);
                }
                let typed_path = !r.picked.iter().any(|n| n == word);
                if typed_path && self.shapec_object(word).is_some() {
                    return self.crv_along_path(word.to_string(), None);
                }
                if self.shapec.as_ref().is_some_and(|r| r.along.path.is_some()) {
                    self.hud
                        .cmd
                        .message(format!("{name}: {word}: pick the boundary object"));
                    self.shapec_ask();
                    return quiet();
                }
                let run = &mut self.shapec.as_mut().expect("running").along;
                if let Err(e) = super::crv_along::option(word, &mut self.shapec_sticky.along, run) {
                    self.hud.cmd.message(e);
                }
                self.shapec_ask();
                quiet()
            }
            Stage::Along => {
                if word.is_empty() {
                    return self.shapec_end(format!("{name} cancelled"), false);
                }
                match super::round_hole::typed_point(word) {
                    Some(p) => self.crv_along_point(p),
                    None => {
                        self.hud
                            .cmd
                            .message(format!("{name}: {word}: type a point, as 1,2,0"));
                        self.shapec_ask();
                        quiet()
                    }
                }
            }
            Stage::Solid
                if !word.is_empty()
                    && matches!(name, "Boss" | "MatchProperties" | "ApplyMeshUVN") =>
            {
                self.shapec_own_option(name, word)
            }
            Stage::Height if name == "OffsetCrvOnSrf" => {
                use super::offset_on_srf::{input, Input};
                match input(word, &mut self.shapec_sticky.offset_srf) {
                    Ok(Input::Distance(d)) => self.offset_srf_run(Some(d), None),
                    Ok(Input::Side(p)) => self.offset_srf_run(None, Some(p)),
                    Ok(Input::Again) => {
                        self.shapec_ask();
                        quiet()
                    }
                    Err(e) => {
                        self.hud.cmd.message(e);
                        self.shapec_ask();
                        quiet()
                    }
                }
            }
            Stage::Height => {
                let point = super::round_hole::typed_point(word);
                let mut flow = self.shapec.as_ref().map(|r| r.fin).unwrap_or_default();
                let act =
                    super::fin::flow_input(&mut flow, word, point, &mut self.shapec_sticky.fin);
                self.fin_act(flow, act)
            }
            Stage::Solid if name == "Patch" => self.patch_start_typed(word),
            // OURS: the annotation to match may be typed by its id.
            Stage::Solid
                if name == "MatchAnnotation"
                    && self.scene.doc.objects.iter().any(|o| o.id_string() == word) =>
            {
                self.shapec_solid_picked(word.to_string())
            }
            Stage::Solid if name == "MatchAnnotation" => {
                self.hud
                    .cmd
                    .message("MatchAnnotation: pick the annotation to match");
                self.shapec_ask();
                quiet()
            }
            Stage::Solid => {
                self.hud.cmd.message(format!("{name}: pick the solid"));
                self.shapec_ask();
                quiet()
            }
            Stage::Centre => {
                use super::round_hole::{parse, Input};
                match parse(word, &mut self.roundh_sticky) {
                    Input::Done => {
                        let k = r.drilled.len();
                        self.shapec_end(
                            format!(
                                "RoundHole: {k} hole{} drilled",
                                if k == 1 { "" } else { "s" }
                            ),
                            false,
                        )
                    }
                    Input::Centre(p) => self.round_hole_at(p),
                    Input::Undo => self.round_hole_undo(),
                    Input::Set => {
                        self.shapec_ask();
                        quiet()
                    }
                    Input::Refused(m) => {
                        self.hud.cmd.message(format!("RoundHole: {m}"));
                        self.shapec_ask();
                        quiet()
                    }
                }
            }
            Stage::Srf if r.vh.is_some() => self.var_handles_word(word),
            Stage::Srf => {
                if word.is_empty() {
                    return self.shapec_end(format!("{name} cancelled"), false);
                }
                if let Some(p) = super::round_hole::typed_point(word) {
                    return self.srf_typed_point(name, p);
                }
                if let Err(e) = super::srf_fillet::option(name, word, &mut self.shapec_sticky.srf) {
                    self.hud.cmd.message(e);
                }
                self.shapec_ask();
                quiet()
            }
            Stage::Hole => {
                let solid = r.solid.clone().unwrap_or_default();
                if word.is_empty() {
                    return self.hole_enter(name, &solid);
                }
                if let Some(p) = super::round_hole::typed_point(word) {
                    return self.hole_point(name, &solid, p);
                }
                self.hole_word(name, &solid, word)
            }
            Stage::Depth => {
                if word.is_empty() {
                    return match self.shapec_sticky.depth {
                        Some(d) => self.shapec_hole(Some(d), None),
                        None => self.shapec_hole(None, None),
                    };
                }
                if word.eq_ignore_ascii_case("Through") {
                    self.shapec_sticky.depth = None;
                    return self.shapec_hole(None, None);
                }
                match word.parse::<f64>() {
                    Ok(v) if v.is_finite() && v > 0.0 => {
                        self.shapec_sticky.depth = Some(v);
                        self.shapec_hole(Some(v), None)
                    }
                    _ => {
                        self.hud.cmd.message(format!(
                            "{name}: {word}: not implemented yet -- type a positive depth, \
                             Through, or pick a depth point"
                        ));
                        self.shapec_ask();
                        quiet()
                    }
                }
            }
        }
    }

    pub(super) fn shapec_click(&mut self, x: f64, y: f64) -> Changed {
        let Some(stage) = self.shapec.as_ref().map(|r| r.stage.clone()) else {
            return Changed::default();
        };
        match stage {
            Stage::Objects | Stage::Solid => {
                // Patch: a click on a surface edge picks that edge (the
                // loop's boundary), not the whole surface (switching the
                // method to LoopFill); a click elsewhere picks objects as
                // before.
                if stage == Stage::Objects
                    && self.shapec.as_ref().is_some_and(|r| r.name == "Patch")
                {
                    if let Some(changed) = self.patch_edge_click(x, y) {
                        return changed;
                    }
                }
                let Some(k) = self.pick_object(x, y) else {
                    return Changed::default();
                };
                let id = self.scene.doc.objects[k as usize].id_string();
                if !self.scene.selected.contains(&k) {
                    self.scene.selected.push(k);
                    self.scene.selected.sort_unstable();
                }
                let r = self.shapec.as_mut().expect("running");
                if stage == Stage::Solid {
                    if r.picked.contains(&id) {
                        // A later pick never re-takes an earlier step's object (owner bug
                        // 2026-12-30); say so instead of ignoring the click silently.
                        let shown = self.object_display_name(k as usize);
                        self.hud.cmd.message(format!(
                            "{shown} was already selected for an earlier prompt"
                        ));
                        return quiet();
                    }
                    if r.name == "ExtrudeCrvAlongCrv" {
                        return self.crv_along_path(id, Some((x, y)));
                    }
                    if r.name == "Patch" {
                        let picked = r.picked.clone();
                        let edges = r.edges.clone();
                        return self.patch_run(picked, Some(id), edges);
                    }
                    if matches!(
                        r.name,
                        "Boss"
                            | "Fin"
                            | "OffsetCrvOnSrf"
                            | "MatchProperties"
                            | "MatchAnnotation"
                            | "ApplyMeshUVN"
                    ) {
                        return self.shapec_solid_picked(id);
                    }
                    r.solid = Some(id);
                    r.stage = if r.name == "RoundHole" {
                        Stage::Centre
                    } else if hole_cmd(r.name) {
                        Stage::Hole
                    } else {
                        Stage::Depth
                    };
                    self.shapec_ask();
                } else if !r.picked.contains(&id) {
                    r.picked.push(id);
                }
                Changed {
                    upload: true,
                    ..quiet()
                }
            }
            Stage::Target => {
                let Some(v) = self.scene.view_at(x, y) else {
                    return Changed::default();
                };
                let f = self.scene.views[v].camera.cplane;
                self.shapec_remap(f)
            }
            Stage::Depth => match self.snapped(x, y) {
                Some(p) => self.shapec_hole(None, Some(p.point)),
                None => Changed::default(),
            },
            Stage::Centre => match self.snapped(x, y) {
                Some(p) => self.round_hole_at(p.point),
                None => Changed::default(),
            },
            Stage::Hole => match self.snapped(x, y) {
                Some(p) => {
                    let r = self.shapec.as_ref().expect("running");
                    let (name, solid) = (r.name, r.solid.clone().unwrap_or_default());
                    self.hole_point(name, &solid, p.point)
                }
                None => Changed::default(),
            },
            Stage::Srf if self.shapec.as_ref().is_some_and(|r| r.vh.is_some()) => {
                self.var_handles_click(x, y)
            }
            Stage::Srf => {
                let name = self.shapec.as_ref().expect("running").name;
                self.srf_click(name, x, y)
            }
            Stage::Cut => match self.snapped(x, y) {
                Some(p) => self.shapec_cut_point(p.point),
                None => Changed::default(),
            },
            Stage::Step => self.step_click(x, y),
            Stage::Height
                if self
                    .shapec
                    .as_ref()
                    .is_some_and(|r| r.name == "OffsetCrvOnSrf") =>
            {
                match self.snapped(x, y) {
                    Some(p) => self.offset_srf_run(None, Some(p.point)),
                    None => Changed::default(),
                }
            }
            Stage::Height => match self.snapped(x, y) {
                Some(p) => {
                    let mut flow = self.shapec.as_ref().map(|r| r.fin).unwrap_or_default();
                    let act =
                        super::fin::flow_point(&mut flow, p.point, &mut self.shapec_sticky.fin);
                    self.fin_act(flow, act)
                }
                None => Changed::default(),
            },
            Stage::Along => match self.snapped(x, y) {
                Some(p) => self.crv_along_point(p.point),
                None => Changed::default(),
            },
            Stage::Radius | Stage::Fit => Changed::default(),
        }
    }

    fn shapec_object(&self, name: &str) -> Option<&crate::document::Object> {
        self.scene
            .doc
            .objects
            .iter()
            .find(|o| o.id_string() == name)
    }

    fn shapec_fillet(&mut self, radius: f64) -> Changed {
        let names = self
            .shapec
            .as_ref()
            .map(|r| r.picked.clone())
            .unwrap_or_default();
        let mut out: Vec<(String, NurbsCurve)> = Vec::new();
        let mut notes: Vec<String> = Vec::new();
        let (mut done, mut skipped) = (0, 0);
        for n in &names {
            match self.shapec_object(n).map(|o| &o.geometry) {
                Some(Geometry::Curve(c)) => match fillet_corners(c, radius) {
                    Ok(f) => {
                        done += f.filleted;
                        skipped += f.skipped;
                        if f.filleted > 0 {
                            out.push((n.clone(), f.curve));
                        }
                    }
                    Err(e) => notes.push(format!("{n}: {e}")),
                },
                Some(_) => notes.push(format!("{n}: not a curve")),
                None => notes.push(format!("{n}: no longer in the document")),
            }
        }
        let mut msg = format!(
            "FilletCorners: {done} corner{} filleted",
            if done == 1 { "" } else { "s" }
        );
        if skipped > 0 {
            msg.push_str(&format!(
                ", {skipped} skipped (radius {} too large)",
                py_g(radius)
            ));
        }
        if !notes.is_empty() {
            msg.push_str(&format!("; {}", notes.join("; ")));
        }
        if out.is_empty() {
            return self.shapec_end(msg, false);
        }
        // Replace each input in place (same id, attributes kept) as ONE record.
        let replaced: Vec<String> = out.iter().map(|(n, _)| n.clone()).collect();
        let by_id: Vec<([u8; 16], NurbsCurve)> = out
            .into_iter()
            .filter_map(|(n, c)| self.shapec_object(&n).map(|o| (o.id, c)))
            .collect();
        let r = self
            .history
            .modify_each(&mut self.scene.doc, &replaced, |id, g| {
                let (_, c) = by_id
                    .iter()
                    .find(|(i, _)| i == id)
                    .ok_or("lost the curve")?;
                *g = Geometry::Curve(c.clone());
                Ok(())
            });
        match r {
            Ok(_) => {
                self.scene.rebuild();
                self.scene.selected.clear();
                self.shapec_end(msg, true)
            }
            Err(e) => self.shapec_end(format!("FilletCorners: {e}"), false),
        }
    }

    fn shapec_remap(&mut self, target: [P3; 4]) -> Changed {
        let Some(r) = self.shapec.as_ref() else {
            return Changed::default();
        };
        let (names, copy) = (r.picked.clone(), r.copy);
        let m = frame_to_frame(&r.source, &target);
        let identity = (0..16).all(|i| {
            let id = if i % 5 == 0 { 1.0 } else { 0.0 };
            (m[i] - id).abs() <= EPS
        });
        if identity {
            return self.shapec_end(
                "RemapCPlane: the source and target CPlanes are the same; nothing moved".into(),
                false,
            );
        }
        let result = if copy {
            // Reference help: the copies keep each input's attributes (layer, colour,
            // name), so each new object is built from its input's document attributes.
            let mut made = Vec::new();
            for n in &names {
                let Some(o) = self.shapec_object(n) else {
                    continue;
                };
                let (id, mut g) = (hd::Id(o.id), o.geometry.clone());
                if let Err(e) = crate::geom::transform(&mut g, &m) {
                    return self.shapec_end(format!("RemapCPlane: {n}: {e}"), false);
                }
                let object = (|| {
                    let a = self.history.authority.as_ref().ok_or("no document")?;
                    let input = a.doc.object(id).ok_or("no such object")?;
                    let mut object = a
                        .doc
                        .new_object(crate::authority::encode(&g)?, input.attributes.layer)
                        .map_err(|e| e.message().to_string())?;
                    object.attributes.color_source = input.attributes.color_source;
                    object.attributes.color = input.attributes.color;
                    object.attributes.name = input.attributes.name.clone();
                    Ok::<_, String>(object)
                })();
                match object {
                    Ok(o) => made.push(o),
                    Err(e) => return self.shapec_end(format!("RemapCPlane: {n}: {e}"), false),
                }
            }
            self.commit_exact("RemapCPlane", &[], Vec::new(), None, made)
                .map(|v| v.len())
        } else {
            self.history.modify(&mut self.scene.doc, &names, |g| {
                crate::geom::transform(g, &m)
            })
        };
        match result {
            Ok(k) => {
                self.scene.rebuild();
                self.scene.selected.clear();
                let verb = if copy { "copied" } else { "remapped" };
                self.shapec_end(
                    format!(
                        "RemapCPlane: {k} object{} {verb}",
                        if k == 1 { "" } else { "s" }
                    ),
                    true,
                )
            }
            Err(e) => self.shapec_end(format!("RemapCPlane: {e}"), false),
        }
    }

    /// Ends the command with `msg`, nothing changed (Esc while its holes compute).
    pub(super) fn shapec_finish(&mut self, msg: String) -> Changed {
        self.shapec_end(msg, false)
    }

    /// Cuts the holes: `depth` (blind along -normal), `point` (blind to that point's
    /// height) or neither (through). In a live session the OCCT work (bounds, tools,
    /// Boolean, checks, the result's document object and display) runs on a worker and
    /// the command stays running until [`App::exact_jobs_poll`] commits it.
    fn shapec_hole(&mut self, depth: Option<f64>, point: Option<P3>) -> Changed {
        let Some(r) = self.shapec.as_ref() else {
            return Changed::default();
        };
        let (curves, solid) = (r.picked.clone(), r.solid.clone().unwrap_or_default());
        let layer = self
            .shapec_object(&solid)
            .and_then(|o| self.layer_id_of(hd::Id(o.id)));
        let color = self
            .shapec_object(&solid)
            .map_or(crate::edit::DEFAULT_COLOR, |o| o.color);
        self.shapec_layer = layer;
        let input = self.shapec_hole_input(&curves, &solid);
        let z = self.scene.camera().cplane[3];
        let build: super::boolean_bg::Build = Box::new(move || {
            let (target, profiles) = input?;
            let (out, k) = hole_result(&target, &profiles, z, depth, point)?;
            Ok(super::boolean_bg::Built {
                made: vec![out],
                remove: vec![solid],
                color,
                extra: None,
                suffix: Some(format!(
                    "MakeHole: {k} hole{} cut",
                    if k == 1 { "" } else { "s" }
                )),
            })
        });
        if self.host_job_allowed() {
            if self.spawn_host_effect(build, super::boolean_bg::HostCmd::MakeHole) {
                self.hud
                    .cmd
                    .message("MakeHole: computing the exact holes... (Esc cancels)");
                return quiet();
            }
            return self.shapec_end("MakeHole: no worker thread could start".into(), false);
        }
        self.shapec_hole_publish(build(), Vec::new(), None)
    }

    /// Commits MakeHole's built result as ONE Undo step (the synchronous path and the
    /// worker's commit alike), with the worker's prepared object and display if any.
    pub(super) fn shapec_hole_publish(
        &mut self,
        built: Result<super::boolean_bg::Built, String>,
        prepared: Vec<(crate::exact::Source, hd::PreparedObject)>,
        display: Option<crate::exact::Prepared>,
    ) -> Changed {
        let name = self.shapec.as_ref().map_or("MakeHole", |r| r.name);
        let mut built = match built {
            Ok(b) => b,
            Err(e) => return self.shapec_end(format!("{name}: {e}"), false),
        };
        let msg = built.suffix.take().unwrap_or_default();
        let mut layers = self.step_take_layers();
        if layers.is_empty() {
            layers.push(self.shapec_layer.take());
        }
        let attrs = layers
            .into_iter()
            .map(|layer| crate::authority::NewAttrs {
                layer,
                name: None,
                group: None,
            })
            .collect();
        self.history.set_new_attrs(attrs, Vec::new());
        match self.publish_built(built, prepared, display) {
            Ok(_) => {
                self.scene.rebuild();
                self.scene.selected.clear();
                self.shapec_end(msg, true)
            }
            Err(e) => self.shapec_end(format!("{name}: {e}"), false),
        }
    }

    /// What MakeHole reads from the document (no OCCT work): the target solid and the
    /// hole curves. Refused by name.
    fn shapec_hole_input(
        &self,
        curves: &[String],
        solid: &str,
    ) -> Result<(crate::exact::Source, Vec<(String, NurbsCurve)>), String> {
        let target = match self.shapec_object(solid).map(|o| &o.geometry) {
            Some(Geometry::Solid(s)) => s.clone(),
            Some(_) => {
                return Err(format!(
                    "{solid}: only an exact solid can be cut yet -- surfaces and meshes are \
                     not implemented yet"
                ))
            }
            None => return Err(format!("{solid}: no longer in the document")),
        };
        let mut profiles = Vec::new();
        for n in curves {
            match self.shapec_object(n).map(|o| &o.geometry) {
                Some(Geometry::Curve(c)) => profiles.push((n.clone(), c.clone())),
                Some(_) => return Err(format!("{n}: not a curve")),
                None => return Err(format!("{n}: no longer in the document")),
            }
        }
        Ok((target, profiles))
    }
}

/// MakeHole's exact result (OCCT; runs on a worker in a live session): each curve's
/// extruded tool subtracted from `target`. `z`: the CPlane Z the curve normals follow.
pub(super) fn hole_result(
    target: &crate::exact::Source,
    curves: &[(String, NurbsCurve)],
    z: P3,
    depth: Option<f64>,
    point: Option<P3>,
) -> Result<(Geometry, usize), String> {
    let (lo, hi) = crate::exact::tight_bounds(target)?;
    let diag = len(sub(hi, lo));
    let centre = mul(add(lo, hi), 0.5);
    let mut tools = Vec::new();
    for (n, c) in curves {
        let (o, mut nrm) = curve_plane(c).map_err(|e| format!("{n}: {e}"))?;
        // OURS: NormalToCurve, oriented with the CPlane Z.
        if dot(nrm, z) < 0.0 {
            nrm = mul(nrm, -1.0);
        }
        let (dir, both) = match (depth, point) {
            (_, Some(p)) => {
                let d = dot(sub(p, o), nrm);
                if d.abs() <= EPS {
                    return Err("the depth point lies in the curve's plane".into());
                }
                (mul(nrm, d), false)
            }
            (Some(d), None) => (mul(nrm, -d), false),
            (None, None) => {
                // Through: past the whole target on both sides of the curve plane.
                let reach = 2.0 * (diag + len(sub(centre, o))) + 1.0;
                (mul(nrm, reach), true)
            }
        };
        let recipe = serde_json::json!({"kind": "extrusion",
            "profile": super::extrusion_profile(c), "dir": dir, "both": both,
            "solid": true});
        match super::exact_solid("MakeHole", recipe)? {
            Geometry::Solid(s) => tools.push(s),
            _ => return Err("the hole tool is not a solid".into()),
        }
    }
    if tools.is_empty() {
        return Err("no hole curves".into());
    }
    let mut operands = vec![target];
    operands.extend(tools.iter());
    let out = crate::exact::boolean("DIFFERENCE", &operands)?;
    let before = crate::exact::tessellate("MakeHole", target, 1.0)?;
    let after = crate::exact::tessellate("MakeHole", &out, 1.0)?;
    if after.faces.is_empty() {
        return Err("the result is empty".into());
    }
    // OURS: unchanged faces and bounds mean the tools missed the solid.
    if after.faces.len() == before.faces.len()
        && crate::exact::tight_bounds(&out).ok() == Some((lo, hi))
        && after.edges.len() == before.edges.len()
    {
        return Err("the hole misses the solid; nothing was cut".into());
    }
    Ok((Geometry::Solid(out), tools.len()))
}

/// Boss, Fin, IntersectSelf and MatchProperties (`boss`, `fin`, `intersect_self`,
/// `match_props`): this session's steps for them.
impl App {
    /// A Boss or MatchProperties option word, then the prompt again.
    fn shapec_own_option(&mut self, name: &str, word: &str) -> Changed {
        let result = if name == "Boss" {
            super::boss::option(word, &mut self.shapec_sticky.boss)
        } else if name == "ApplyMeshUVN" {
            super::apply_mesh_uvn::option(word, &mut self.shapec_sticky.uvn)
        } else {
            match super::match_props::option(word, &mut self.shapec_sticky.matchp) {
                Ok(true) => Ok(()),
                Ok(false) => Err(format!("{name}: {word}: not implemented yet")),
                Err(e) => Err(e),
            }
        };
        if let Err(e) = result {
            self.hud.cmd.message(e);
        }
        self.shapec_ask();
        quiet()
    }

    /// The second pick (the boundary, the surface or the object to match).
    pub(super) fn shapec_solid_picked(&mut self, id: String) -> Changed {
        let Some(r) = self.shapec.as_mut() else {
            return Changed::default();
        };
        r.solid = Some(id.clone());
        match r.name {
            "Boss" => self.boss_run(),
            "ApplyMeshUVN" => {
                let (picked, scale) = (r.picked.clone(), self.shapec_sticky.uvn.scale);
                match self.apply_mesh_uvn(&picked, &id, scale) {
                    Ok(msg) => self.shapec_end(msg, true),
                    Err(e) => self.shapec_end(e, false),
                }
            }
            "Fin" | "OffsetCrvOnSrf" => {
                r.stage = Stage::Height;
                self.shapec_ask();
                quiet()
            }
            "MatchAnnotation" => {
                let targets = r.picked.clone();
                let done = self.match_annotation_apply(&targets, &id);
                self.shapec = None;
                self.after_layer_edit(Ok(done.unwrap_or_else(|e| format!("MatchAnnotation: {e}"))))
            }
            _ => {
                let (targets, on) = (r.picked.clone(), self.shapec_sticky.matchp);
                let done = self.match_properties_apply(&targets, &id, on);
                self.shapec = None;
                self.after_layer_edit(done.map_err(|e| format!("MatchProperties: {e}")))
            }
        }
    }

    /// Builds the bosses. In a live session the OCCT work runs on a worker and the
    /// command stays running until [`App::exact_jobs_poll`] commits it (ONE Undo step).
    fn boss_run(&mut self) -> Changed {
        let Some(r) = self.shapec.as_ref() else {
            return Changed::default();
        };
        let (curves, solid) = (r.picked.clone(), r.solid.clone().unwrap_or_default());
        let layer = self
            .shapec_object(&solid)
            .and_then(|o| self.layer_id_of(hd::Id(o.id)));
        let color = self
            .shapec_object(&solid)
            .map_or(crate::edit::DEFAULT_COLOR, |o| o.color);
        self.shapec_layer = layer;
        let input = self.shapec_hole_input(&curves, &solid);
        let z = self.scene.camera().cplane[3];
        let sticky = self.shapec_sticky.boss;
        let build: super::boolean_bg::Build = Box::new(move || {
            let (target, profiles) = input?;
            let (out, b, h) = super::boss::boss_result(&target, &profiles, z, sticky)?;
            Ok(super::boolean_bg::Built {
                made: vec![out],
                remove: vec![solid],
                color,
                extra: None,
                suffix: Some(super::boss::report(b, h)),
            })
        });
        if self.host_job_allowed() {
            if self.spawn_host_effect(build, super::boolean_bg::HostCmd::Boss) {
                self.hud
                    .cmd
                    .message("Boss: computing the exact bosses... (Esc cancels)");
                return quiet();
            }
            return self.shapec_end("Boss: no worker thread could start".into(), false);
        }
        self.shapec_hole_publish(build(), Vec::new(), None)
    }

    /// A Fin height-flow step's outcome: stay (prompt again) or build.
    fn fin_act(&mut self, flow: super::fin::Flow, act: Result<super::fin::Act, String>) -> Changed {
        if let Some(r) = self.shapec.as_mut() {
            r.fin = flow;
        }
        match act {
            Ok(super::fin::Act::Build(h, end)) => self.fin_run(h, end),
            Ok(super::fin::Act::Stay) => {
                self.shapec_ask();
                quiet()
            }
            Err(e) => {
                self.hud.cmd.message(e);
                self.shapec_ask();
                quiet()
            }
        }
    }

    /// Builds the fins at `height` (tapered by `end`) and ends the command (ONE Undo step).
    fn fin_run(&mut self, height: f64, end: super::fin::End) -> Changed {
        let Some(r) = self.shapec.as_ref() else {
            return Changed::default();
        };
        let (curves, surface) = (r.picked.clone(), r.solid.clone().unwrap_or_default());
        let tangent = self.shapec_sticky.fin.tangent;
        let made = (|| -> Result<(Vec<Geometry>, Option<hd::Id>), String> {
            let o = self.shapec_object(&surface).ok_or("the surface is gone")?;
            let sid = hd::Id(o.id);
            let a = self.history.authority.as_ref().ok_or("no document")?;
            let bytes = a
                .doc
                .exact_shape_of(sid)
                .map_err(|e| format!("the surface has no exact shape ({})", e.message()))?;
            let src = crate::exact::Source::Master(bytes.to_vec());
            let (lo, hi) = crate::exact::tight_bounds(&src)?;
            let size = len(sub(hi, lo));
            let mut out = Vec::new();
            let mut layer = None;
            let dir_at = |c: &NurbsCurve, t: f64| -> Result<(P3, P3), String> {
                let n =
                    narwhal_pure_core::nearest::Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)
                        .ok_or("the curve cannot be evaluated")?;
                let [p, d] = n.point_and_tangent(t);
                match crate::exact::nearest_face_frame(&bytes, p)? {
                    Some([_, _, _, nrm]) => {
                        let v = if tangent { cross(nrm, d) } else { nrm };
                        Ok((p, unit(v)))
                    }
                    None => Err("the picked object is not a surface".into()),
                }
            };
            // The end height: typed, or from the location picked near the nearest curve.
            let h_end = match end {
                super::fin::End::Uniform => height,
                super::fin::End::Height(e) => e,
                super::fin::End::Pick(q) => {
                    let mut best: Option<(f64, NurbsCurve, f64, f64, f64)> = None;
                    for n in &curves {
                        if let Some(Geometry::Curve(c)) = self.shapec_object(n).map(|o| &o.geometry)
                        {
                            let Some(nb) = narwhal_pure_core::nearest::Nurbs::new(
                                c.order, &c.knots, &c.cvs, c.rational,
                            ) else {
                                continue;
                            };
                            let (t0, t1) = nb.domain();
                            let cl = narwhal_pure_core::nearest::search(&nb, q, false);
                            if best.as_ref().is_none_or(|b| cl.distance < b.0) {
                                best = Some((cl.distance, c.clone(), cl.t, t0, t1));
                            }
                        }
                    }
                    let (_, c, t, t0, t1) = best.ok_or("no curve to measure the height on")?;
                    let (p, d) = dir_at(&c, t)?;
                    let h1 = dot(sub(q, p), d);
                    super::fin::end_height(height, h1, (t - t0) / (t1 - t0))?
                }
            };
            for n in &curves {
                let c = match self.shapec_object(n).map(|o| (&o.geometry, o.id)) {
                    Some((Geometry::Curve(c), id)) => {
                        layer = layer.or_else(|| self.layer_id_of(hd::Id(id)));
                        c.clone()
                    }
                    Some(_) => return Err(format!("{n}: not a curve")),
                    None => return Err(format!("{n}: no longer in the document")),
                };
                let at = super::fin::samples(&c)?;
                let mut frames = Vec::new();
                for (p, _) in &at {
                    match crate::exact::nearest_face_frame(&bytes, *p)? {
                        Some([foot, _, _, nrm]) => frames.push((foot, nrm)),
                        None => return Err("the picked object is not a surface".into()),
                    }
                }
                out.push(super::fin::fin_tapered(
                    &c,
                    &at,
                    &frames,
                    size,
                    (height, h_end),
                    tangent,
                )?);
            }
            Ok((out, layer))
        })();
        let (geoms, layer) = match made {
            Ok(m) => m,
            Err(e) => return self.shapec_end(format!("Fin: {e}"), false),
        };
        let k = geoms.len();
        let attrs = self.history.named("Fin", vec![layer; k]);
        self.history.set_new_attrs(attrs, Vec::new());
        let done = self
            .history
            .add_all(&mut self.scene.doc, geoms, crate::edit::DEFAULT_COLOR);
        self.scene.rebuild();
        match done {
            Ok(_) => self.shapec_end(
                format!("Fin: {k} fin{} built", if k == 1 { "" } else { "s" }),
                true,
            ),
            Err(e) => self.shapec_end(format!("Fin: {e}"), false),
        }
    }

    /// OffsetCrvOnSrf (#1638): the offsets by signed `distance` (or the sticky distance
    /// toward `side`), BothSides making both; added as ONE Undo step, the route of each
    /// (exact, or the named approximation with its deviation) reported.
    fn offset_srf_run(&mut self, distance: Option<f64>, side: Option<P3>) -> Changed {
        use super::offset_on_srf::{offset_on_surface, side_distance, Route};
        let Some(r) = self.shapec.as_ref() else {
            return Changed::default();
        };
        let (curves, surface) = (r.picked.clone(), r.solid.clone().unwrap_or_default());
        let sticky = self.shapec_sticky.offset_srf;
        type Made = (Vec<Geometry>, Vec<String>, Option<hd::Id>);
        let made = (|| -> Result<Made, String> {
            let o = self.shapec_object(&surface).ok_or("the surface is gone")?;
            let sid = hd::Id(o.id);
            let a = self.history.authority.as_ref().ok_or("no document")?;
            let bytes = a
                .doc
                .exact_shape_of(sid)
                .map_err(|e| format!("the surface has no exact shape ({})", e.message()))?;
            let src = crate::exact::Source::Master(bytes.to_vec());
            let (lo, hi) = crate::exact::tight_bounds(&src)?;
            let size = len(sub(hi, lo));
            let mut frame = |q: P3| -> Result<(P3, P3), String> {
                match crate::exact::nearest_face_frame(&bytes, q)? {
                    Some([foot, _, _, n]) => Ok((foot, n)),
                    None => Err("the picked object is not a surface".into()),
                }
            };
            let (mut out, mut lines, mut layer) = (Vec::new(), Vec::new(), None);
            for n in &curves {
                let c = match self.shapec_object(n).map(|o| (&o.geometry, o.id)) {
                    Some((Geometry::Curve(c), id)) => {
                        layer = layer.or_else(|| self.layer_id_of(hd::Id(id)));
                        c.clone()
                    }
                    Some(_) => return Err(format!("{n}: not a curve")),
                    None => return Err(format!("{n}: no longer in the document")),
                };
                let d = match (distance, side) {
                    (Some(d), _) => d,
                    (None, Some(p)) => side_distance(&c, sticky.distance, p, size, &mut frame)?,
                    _ => sticky.distance,
                };
                let ds = if sticky.both { vec![d, -d] } else { vec![d] };
                for d in ds {
                    let (g, route) = offset_on_surface(&c, d, size, &mut frame)?;
                    if let Route::Approx(dev) = route {
                        lines.push(format!(
                            "OffsetCrvOnSrf: approx (geodesic fit), deviation {dev:.3e}"
                        ));
                    }
                    out.push(Geometry::Curve(g));
                }
            }
            Ok((out, lines, layer))
        })();
        let (geoms, lines, layer) = match made {
            Ok(m) => m,
            Err(e) => return self.shapec_end(format!("OffsetCrvOnSrf: {e}"), false),
        };
        for l in lines {
            self.hud.cmd.message(l);
        }
        let k = geoms.len();
        let attrs = self.history.named("OffsetCrvOnSrf", vec![layer; k]);
        self.history.set_new_attrs(attrs, Vec::new());
        let done = self
            .history
            .add_all(&mut self.scene.doc, geoms, crate::edit::DEFAULT_COLOR);
        self.scene.rebuild();
        match done {
            Ok(_) => self.shapec_end(
                format!(
                    "OffsetCrvOnSrf: {k} offset curve{} made",
                    if k == 1 { "" } else { "s" }
                ),
                true,
            ),
            Err(e) => self.shapec_end(format!("OffsetCrvOnSrf: {e}"), false),
        }
    }

    /// Each curve against itself; points and overlap curves added as ONE Undo step.
    fn intersect_self_run(&mut self, names: Vec<String>) -> Changed {
        let mut geoms = Vec::new();
        let mut lines = Vec::new();
        let mut layer = None;
        for n in &names {
            let Some(o) = self.shapec_object(n) else {
                continue;
            };
            let Geometry::Curve(c) = &o.geometry else {
                lines.push(format!("{n}: not a curve, skipped"));
                continue;
            };
            let id = hd::Id(o.id);
            match super::intersect_self::self_intersections(c) {
                Ok(f) => {
                    layer = layer.or_else(|| self.layer_id_of(id));
                    lines.push(format!(
                        "{n}: {} self-intersection point{}, {} overlap{}",
                        f.points.len(),
                        if f.points.len() == 1 { "" } else { "s" },
                        f.overlaps.len(),
                        if f.overlaps.len() == 1 { "" } else { "s" }
                    ));
                    geoms.extend(f.points.into_iter().map(Geometry::Point));
                    geoms.extend(f.overlaps.into_iter().map(Geometry::Curve));
                }
                Err(e) => lines.push(format!("{n}: {e}")),
            }
        }
        let k = geoms.len();
        if k > 0 {
            let attrs = self.history.named("IntersectSelf", vec![layer; k]);
            self.history.set_new_attrs(attrs, Vec::new());
            let done = self
                .history
                .add_all(&mut self.scene.doc, geoms, crate::edit::DEFAULT_COLOR);
            self.scene.rebuild();
            if let Err(e) = done {
                return self.shapec_end(format!("IntersectSelf: {e}"), false);
            }
        }
        for l in lines {
            self.hud.cmd.message(format!("IntersectSelf: {l}"));
        }
        self.shapec_end(
            format!(
                "IntersectSelf: found {k} result{}",
                if k == 1 { "" } else { "s" }
            ),
            k > 0,
        )
    }
}

#[cfg(test)]
#[cfg_attr(not(feature = "exact"), allow(dead_code))]
impl App {
    pub(super) fn pick_object_named_for_test(&self, name: &str) -> u32 {
        self.scene
            .doc
            .objects
            .iter()
            .position(|o| o.id_string() == name)
            .unwrap() as u32
    }

    /// The second pick of Boss, Fin or MatchProperties as a click on object `k`.
    pub(super) fn shapec_pick_solid_for_test(&mut self, k: u32) -> Changed {
        let id = self.scene.doc.objects[k as usize].id_string();
        assert_eq!(self.shapec.as_ref().expect("running").stage, Stage::Solid);
        self.shapec_solid_picked(id)
    }

    /// FitCrv: the curve picks as clicks would feed them.
    pub(super) fn shapec_pick_curves_for_test(&mut self, names: Vec<String>) {
        self.shapec.as_mut().expect("running").picked = names;
    }

    /// The solid-pick step as a click on object `k` would feed it.
    pub(super) fn shapec_pick_for_test(&mut self, k: u32) {
        let id = self.scene.doc.objects[k as usize].id_string();
        let r = self.shapec.as_mut().expect("running");
        assert_eq!(r.stage, Stage::Solid);
        r.solid = Some(id);
        r.stage = Stage::Depth;
        self.shapec_ask();
    }
}

impl Running {
    /// RoundHole: the solid the next hole drills.
    pub(super) fn solid_name(&self) -> Option<String> {
        self.solid.clone()
    }
}

impl App {
    /// RoundHole drilled `prev` into `next`.
    pub(super) fn shapec_drilled(&mut self, prev: String, next: String) {
        if let Some(r) = self.shapec.as_mut() {
            r.drilled.push(prev);
            r.solid = Some(next);
        }
    }

    /// RoundHole's last drilled solid's previous name, taken off its list.
    pub(super) fn shapec_undrill(&mut self) -> Option<String> {
        self.shapec.as_mut()?.drilled.pop()
    }

    pub(super) fn shapec_set_solid(&mut self, name: String) {
        if let Some(r) = self.shapec.as_mut() {
            r.solid = Some(name);
        }
    }

    /// Asks the running step's prompt again.
    pub(super) fn shapec_reask(&mut self) {
        self.shapec_ask();
    }
}

impl App {
    /// LineThroughPt on `names`, ending the command.
    fn shapec_line_through(&mut self, names: Vec<String>) -> Changed {
        match self.line_through_points(&names) {
            Ok(msg) => self.shapec_end(msg, true),
            Err(e) => self.shapec_end(format!("LineThroughPt: {e}; nothing changed"), false),
        }
    }

    /// SimplifyCrv on `names`, ending the command.
    fn shapec_simplify(&mut self, names: Vec<String>) -> Changed {
        match self.simplify_curves(&names) {
            Ok((msg, changed)) => self.shapec_end(msg, changed),
            Err(e) => self.shapec_end(format!("SimplifyCrv: {e}"), false),
        }
    }
}

impl App {
    /// MoveHole / CopyHole: the run's holes and points.
    pub(super) fn shapec_hole_state(&self) -> Option<super::move_hole::State> {
        self.shapec.as_ref().map(|r| r.hole.clone())
    }

    pub(super) fn shapec_hole_set(&mut self, s: super::move_hole::State) {
        if let Some(r) = self.shapec.as_mut() {
            r.hole = s;
        }
    }

    /// FilletSrf / ChamferSrf: the picks so far.
    pub(super) fn shapec_srf_picks(&self) -> super::srf_fillet::Picks {
        self.shapec
            .as_ref()
            .map(|r| r.srf.clone())
            .unwrap_or_default()
    }

    /// FilletSrf / ChamferSrf: the picks; the first surface keeps the result's layer.
    pub(super) fn shapec_srf_set(&mut self, picks: super::srf_fillet::Picks) {
        if let Some(r) = self.shapec.as_mut() {
            r.solid = picks.first().map(|(n, _)| n.clone());
            r.srf = picks;
        }
    }

    /// The object whose layer the result takes (NetworkSrf: the first curve).
    pub(super) fn shapec_set_target(&mut self, name: String) {
        if let Some(r) = self.shapec.as_mut() {
            r.solid = Some(name);
        }
    }

    /// The handle step's state (B38.36).
    pub(super) fn shapec_var_handles(&self) -> Option<&super::var_handles::Handles> {
        self.shapec.as_ref()?.vh.as_ref()
    }

    pub(super) fn shapec_var_handles_set(&mut self, h: Option<super::var_handles::Handles>) {
        if let Some(r) = self.shapec.as_mut() {
            r.vh = h;
        }
    }

    pub(super) fn shapec_srf_sticky(&self) -> super::srf_fillet::Sticky {
        self.shapec_sticky.srf.clone()
    }

    pub(super) fn shapec_reask_quiet(&mut self) -> Changed {
        self.shapec_ask();
        quiet()
    }

    /// Ends a MoveHole / CopyHole with `msg`, nothing changed.
    pub(super) fn shapec_hole_end(&mut self, msg: String) -> Changed {
        self.shapec_end(msg, false)
    }

    /// ExtrudeCrvAlongCrv (#1293): the path picked at screen point `at` (None: typed by
    /// name, it runs from its start); the profiles are moved along it from its end nearer
    /// the pick. Refused by name, nothing changed.
    fn crv_along_path(&mut self, path: String, at: Option<(f64, f64)>) -> Changed {
        const NAME: &str = "ExtrudeCrvAlongCrv";
        if let Some(r) = self.shapec.as_ref().filter(|r| r.along.path.is_some()) {
            if r.along.to_boundary {
                return self.crv_along_boundary(path);
            }
        }
        let picked = self
            .shapec
            .as_ref()
            .map(|r| r.picked.clone())
            .unwrap_or_default();
        let curve = |a: &Self, n: &str| match a.shapec_object(n).map(|o| &o.geometry) {
            Some(Geometry::Curve(c)) => Ok(c.clone()),
            _ => Err(format!("{NAME}: {n} is not a curve. Nothing was changed.")),
        };
        let mut path_curve = match curve(self, &path) {
            Ok(c) => c,
            Err(e) => return self.shapec_end(e, false),
        };
        let mut profiles = Vec::new();
        for n in &picked {
            match curve(self, n) {
                Ok(c) => profiles.push((n.clone(), c)),
                Err(e) => return self.shapec_end(e, false),
            }
        }
        // OURS: the path starts at the end nearer the pick (on screen).
        let end = |c: &NurbsCurve, last: bool| {
            let k = if last { c.cvs.len() - 4 } else { 0 };
            let w = c.cvs[k + 3];
            [c.cvs[k] / w, c.cvs[k + 1] / w, c.cvs[k + 2] / w]
        };
        let screen = |p: P3| crate::snap::project(self.scene.camera(), p);
        if let (Some(at), Some(s), Some(e)) = (
            at,
            screen(end(&path_curve, false)),
            screen(end(&path_curve, true)),
        ) {
            let d = |q: (f64, f64)| (q.0 - at.0).powi(2) + (q.1 - at.1).powi(2);
            if d(e) < d(s) {
                path_curve = super::crv_along::reversed(&path_curve);
            }
        }
        let color = picked
            .first()
            .and_then(|n| self.shapec_object(n))
            .map_or(crate::edit::DEFAULT_COLOR, |o| o.color);
        if let Some(r) = self.shapec.as_mut() {
            r.solid = picked.first().cloned();
            if r.along.sub_curve || r.along.to_boundary {
                if !r.along.to_boundary {
                    r.stage = Stage::Along;
                }
                r.along.path = Some(path_curve);
                self.shapec_ask();
                return quiet();
            }
        }
        self.crv_along_go(profiles, path_curve, color, None)
    }

    /// The profiles of the run (refused by name), and their colour.
    #[allow(clippy::type_complexity)]
    fn crv_along_profiles(&self) -> Result<(Vec<(String, NurbsCurve)>, [u8; 4]), String> {
        let picked = self
            .shapec
            .as_ref()
            .map(|r| r.picked.clone())
            .unwrap_or_default();
        let mut profiles = Vec::new();
        for n in &picked {
            match self.shapec_object(n).map(|o| &o.geometry) {
                Some(Geometry::Curve(c)) => profiles.push((n.clone(), c.clone())),
                _ => {
                    return Err(format!(
                        "ExtrudeCrvAlongCrv: {n} is not a curve. Nothing was changed."
                    ))
                }
            }
        }
        let color = picked
            .first()
            .and_then(|n| self.shapec_object(n))
            .map_or(crate::edit::DEFAULT_COLOR, |o| o.color);
        Ok((profiles, color))
    }

    fn crv_along_go(
        &mut self,
        profiles: Vec<(String, NurbsCurve)>,
        path: NurbsCurve,
        color: [u8; 4],
        boundary: Option<serde_json::Value>,
    ) -> Changed {
        let build =
            super::crv_along::build(profiles, path, self.shapec_sticky.along, color, boundary);
        self.shapec_spawn_or_publish("ExtrudeCrvAlongCrv", build)
    }

    /// SubCurve: a point along the path (projected onto it); the second one builds.
    fn crv_along_point(&mut self, p: P3) -> Changed {
        const NAME: &str = "ExtrudeCrvAlongCrv";
        let Some(r) = self.shapec.as_mut() else {
            return Changed::default();
        };
        let Some(path) = r.along.path.clone() else {
            return Changed::default();
        };
        let Some(t) = super::crv_along::closest_param(&path, p) else {
            return self.shapec_end(format!("{NAME}: the path curve has invalid data"), false);
        };
        r.along.picks.push(t);
        if r.along.picks.len() < 2 {
            self.shapec_ask();
            return quiet();
        }
        let (a, b) = (r.along.picks[0], r.along.picks[1]);
        let sub = match super::crv_along::sub_path(&path, a, b) {
            Ok(c) => c,
            Err(e) => return self.shapec_end(format!("{NAME}: {e}. Nothing was changed."), false),
        };
        match self.crv_along_profiles() {
            Ok((profiles, color)) => self.crv_along_go(profiles, sub, color, None),
            Err(e) => self.shapec_end(e, false),
        }
    }

    /// ToBoundary: the boundary object picked; it must be exact.
    fn crv_along_boundary(&mut self, id: String) -> Changed {
        const NAME: &str = "ExtrudeCrvAlongCrv";
        let bytes = match self.shapec_object(&id).map(|o| &o.geometry) {
            Some(Geometry::Solid(s)) => crate::exact::brep_bytes(s).map(|b| b.to_vec()),
            _ => Err(format!("{id} is not a surface or polysurface")),
        };
        let bytes = match bytes {
            Ok(b) => b,
            Err(e) => {
                self.hud
                    .cmd
                    .message(format!("{NAME}: {e} -- pick the boundary"));
                self.shapec_ask();
                return quiet();
            }
        };
        let Some(path) = self.shapec.as_ref().and_then(|r| r.along.path.clone()) else {
            return Changed::default();
        };
        let boundary = super::intersect::native_master_recipe(&bytes);
        match self.crv_along_profiles() {
            Ok((profiles, color)) => self.crv_along_go(profiles, path, color, Some(boundary)),
            Err(e) => self.shapec_end(e, false),
        }
    }

    /// Runs a MoveHole / CopyHole build on a worker in a live session (else now) and
    /// commits it as ONE Undo record, the target's layer kept.
    pub(super) fn shapec_spawn_or_publish(
        &mut self,
        name: &'static str,
        build: super::boolean_bg::Build,
    ) -> Changed {
        use super::boolean_bg::HostCmd;
        let solid = self
            .shapec
            .as_ref()
            .and_then(|r| r.solid.clone())
            .unwrap_or_default();
        self.shapec_layer = self
            .shapec_object(&solid)
            .and_then(|o| self.layer_id_of(hd::Id(o.id)));
        let cmd = match name {
            "CopyHole" => HostCmd::CopyHole,
            "MirrorHole" => HostCmd::MirrorHole,
            "RotateHole" => HostCmd::RotateHole,
            "ArrayHolePolar" => HostCmd::ArrayHolePolar,
            "FilletSrf" => HostCmd::FilletSrf,
            "FilletSrfToRail" => HostCmd::FilletSrfToRail,
            "FilletSrfCrv" => HostCmd::FilletSrfCrv,
            "ExtrudeSrfToBoundary" => HostCmd::ExtrudeSrfToBoundary,
            "ChamferSrf" => HostCmd::ChamferSrf,
            "VariableFilletSrf" => HostCmd::VariableFilletSrf,
            "VariableChamferSrf" => HostCmd::VariableChamferSrf,
            "VariableOffsetSrf" => HostCmd::VariableOffsetSrf,
            "NetworkSrf" => HostCmd::NetworkSrf,
            "Patch" => HostCmd::Patch,
            "ExtrudeCrvAlongCrv" => HostCmd::ExtrudeCrvAlongCrv,
            _ => HostCmd::MoveHole,
        };
        if self.host_job_allowed() {
            if self.spawn_host_effect(build, cmd) {
                self.hud.cmd.message(format!(
                    "{name}: computing the exact {}... (Esc cancels)",
                    if name.ends_with("Hole") {
                        "hole"
                    } else {
                        "surface"
                    }
                ));
                return quiet();
            }
            return self.shapec_end(format!("{name}: no worker thread could start"), false);
        }
        self.shapec_hole_publish(build(), Vec::new(), None)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    fn put(a: &mut App, g: Geometry) -> String {
        a.ensure_authority().unwrap();
        let n = a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
        a.sync();
        n
    }

    fn select(a: &mut App, names: &[&String]) {
        a.scene.selected = a
            .scene
            .doc
            .objects
            .iter()
            .enumerate()
            .filter(|(_, o)| names.contains(&&o.id_string()))
            .map(|(k, _)| k as u32)
            .collect();
        a.sync();
    }

    fn curve_of(a: &App, name: &str) -> NurbsCurve {
        match &a.shapec_object(name).unwrap().geometry {
            Geometry::Curve(c) => c.clone(),
            g => panic!("{g:?}"),
        }
    }

    /// The rational quadratic Bezier piece `k` at its middle.
    fn piece_mid(c: &NurbsCurve, k: usize) -> P3 {
        let h = |i: usize| &c.cvs[4 * i..4 * i + 4];
        let (a, b, e) = (h(2 * k), h(2 * k + 1), h(2 * k + 2));
        let s: Vec<f64> = (0..4)
            .map(|j| 0.25 * a[j] + 0.5 * b[j] + 0.25 * e[j])
            .collect();
        [s[0] / s[3], s[1] / s[3], s[2] / s[3]]
    }

    fn square(side: f64) -> NurbsCurve {
        crate::geom::polyline(&[
            [0.0, 0.0, 0.0],
            [side, 0.0, 0.0],
            [side, side, 0.0],
            [0.0, side, 0.0],
            [0.0, 0.0, 0.0],
        ])
    }

    #[test]
    fn every_command_is_host_run_and_not_refused() {
        for n in NAMES {
            assert!(crate::app::HOST_RUN_COMMANDS.contains(n), "{n}");
            assert!(crate::commands::refusal(&n.to_lowercase()).is_none(), "{n}");
        }
    }

    /// A square of side 10 with r=2: four lines of length 6 and four exact quarter
    /// arcs (each arc's midpoint is exactly r from its centre), closed, one curve.
    #[test]
    fn fillet_corners_square_gives_four_lines_and_four_true_arcs() {
        let f = fillet_corners(&square(10.0), 2.0).unwrap();
        assert_eq!((f.filleted, f.skipped), (4, 0));
        let c = &f.curve;
        assert_eq!(c.order, 3);
        assert_eq!(c.cvs.len() / 4, 17, "8 quadratic pieces");
        assert!(c.rational);
        let first = &c.cvs[0..4];
        let last = &c.cvs[c.cvs.len() - 4..];
        assert_eq!(first, last, "closed");
        let (mut lines, mut arcs) = (0, 0);
        let centres = [[8.0, 2.0], [8.0, 8.0], [2.0, 8.0], [2.0, 2.0]];
        for k in 0..8 {
            let w = c.cvs[4 * (2 * k + 1) + 3];
            let span = c.knots[2 * k + 2] - c.knots[2 * k];
            if (w - 1.0).abs() < 1e-12 {
                lines += 1;
                assert!((span - 6.0).abs() < 1e-12, "line length {span}");
            } else {
                arcs += 1;
                assert!((w - std::f64::consts::FRAC_PI_4.cos()).abs() < 1e-12);
                let m = piece_mid(c, k);
                let d = centres
                    .iter()
                    .map(|q| ((m[0] - q[0]).powi(2) + (m[1] - q[1]).powi(2)).sqrt())
                    .fold(f64::MAX, f64::min);
                assert!((d - 2.0).abs() < 1e-12, "arc midpoint off the circle: {d}");
            }
        }
        assert_eq!((lines, arcs), (4, 4));
    }

    #[test]
    fn fillet_corners_skips_a_radius_that_overruns_and_refuses_curves() {
        let f = fillet_corners(&square(10.0), 6.0).unwrap();
        assert_eq!((f.filleted, f.skipped), (0, 4));
        // An open L: one corner, its own legs long enough.
        let l = crate::geom::polyline(&[[0.0, 5.0, 0.0], [0.0, 0.0, 0.0], [5.0, 0.0, 0.0]]);
        let f = fillet_corners(&l, 1.0).unwrap();
        assert_eq!((f.filleted, f.skipped), (1, 0));
        assert_eq!(&f.curve.cvs[0..3], &[0.0, 5.0, 0.0]);
        let mut cubic = square(10.0);
        cubic.order = 4;
        assert!(fillet_corners(&cubic, 1.0)
            .unwrap_err()
            .contains("not implemented yet"));
    }

    /// A line into a quarter arc (centre 5,0 r 5) with a 90 degree kink, r = 1: the
    /// fillet circle is centre (5 - sqrt 35, 1), tangent to the line (y = 0) and outside
    /// the arc's circle (|q - c| = 6). Every evaluated point of each output piece lies
    /// EXACTLY on its line or circle; the outer ends are kept.
    #[test]
    fn fillet_corners_line_into_arc_is_exact() {
        let line = Seg::Line {
            a: [-5.0, 0.0, 0.0],
            d: [1.0, 0.0, 0.0],
            len: 5.0,
        };
        let arc = Seg::Arc {
            c: [5.0, 0.0, 0.0],
            r: 5.0,
            e1: [-1.0, 0.0, 0.0],
            e2: [0.0, 1.0, 0.0],
            sweep: std::f64::consts::FRAC_PI_2,
        };
        let input = assemble(&[
            line.piece(0.0, 5.0),
            arc.piece(0.0, std::f64::consts::FRAC_PI_2),
        ]);
        let f = fillet_corners(&input, 1.0).unwrap();
        assert_eq!((f.filleted, f.skipped), (1, 0));
        let c = &f.curve;
        assert_eq!(c.cvs.len() / 4, 7, "line, fillet, arc");
        let n =
            narwhal_pure_core::nearest::Nurbs::new(c.order, &c.knots, &c.cvs, c.rational).unwrap();
        let q = [5.0 - 35f64.sqrt(), 1.0, 0.0];
        let d = |a: P3, b: P3| len(sub(a, b));
        for k in 0..3 {
            let (t0, t1) = (c.knots[2 * k], c.knots[2 * k + 2]);
            for i in 0..=10 {
                let p = n.point(t0 + (t1 - t0) * i as f64 / 10.0);
                let off = match k {
                    0 => p[1].abs(),
                    1 => (d(p, q) - 1.0).abs(),
                    _ => (d(p, [5.0, 0.0, 0.0]) - 5.0).abs(),
                };
                assert!(off < 1e-12 && p[2] == 0.0, "piece {k}: {p:?} off by {off}");
            }
        }
        let (a, b) = n.domain();
        assert!(d(n.point(a), [-5.0, 0.0, 0.0]) < 1e-12);
        assert!(d(n.point(b), [5.0, 5.0, 0.0]) < 1e-12);
        // G1 at both tangent points: the pieces' tangents agree across each knot.
        for k in [1, 2] {
            let t = c.knots[2 * k];
            let [_, u] = n.point_and_tangent(t - 1e-9);
            let [_, w] = n.point_and_tangent(t + 1e-9);
            assert!(
                len(cross(unit(u), unit(w))) < 1e-6,
                "kink left at piece {k}"
            );
        }
        // Too large a radius is skipped and the curve kept.
        let f = fillet_corners(&input, 50.0).unwrap();
        assert_eq!((f.filleted, f.skipped), (0, 1));
    }

    /// Refused by name: an arc-arc kink, a free-form degree-2 piece, a non-planar kink.
    #[test]
    fn fillet_corners_refuses_what_it_cannot_make_exactly() {
        let arc = |c: P3, e1: P3, e2: P3| Seg::Arc {
            c,
            r: 1.0,
            e1,
            e2,
            sweep: 1.0,
        };
        let a1 = arc([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
        let end = a1.at(1.0);
        let a2 = arc(add(end, [0.0, -1.0, 0.0]), [0.0, 1.0, 0.0], [1.0, 0.0, 0.0]);
        let c = assemble(&[a1.piece(0.0, 1.0), a2.piece(0.0, 1.0)]);
        let e = fillet_corners(&c, 0.1).unwrap_err();
        assert!(
            e.contains("two arcs") && e.contains("not implemented yet"),
            "{e}"
        );
        let free = super::super::curve_cmds::control_point_curve(
            &[[0.0; 3], [1.0, 1.0, 0.0], [2.0, 0.0, 0.0], [3.0, 1.0, 0.0]],
            2,
        );
        let e = fillet_corners(&free, 0.1).unwrap_err();
        assert!(
            e.contains("free-form") && e.contains("not implemented yet"),
            "{e}"
        );
        let line = Seg::Line {
            a: [-5.0, 0.0, 0.0],
            d: [1.0, 0.0, 0.0],
            len: 5.0,
        };
        let tilted = arc([0.0, 0.0, 1.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]);
        let c = assemble(&[line.piece(0.0, 5.0), tilted.piece(0.0, 1.0)]);
        let e = fillet_corners(&c, 0.1).unwrap_err();
        assert!(e.contains("one plane"), "{e}");
    }

    #[test]
    fn fillet_corners_replaces_the_curve_as_one_undo() {
        let mut a = app();
        let n = put(&mut a, Geometry::Curve(square(10.0)));
        select(&mut a, &[&n]);
        typed(&mut a, "FilletCorners\n2\n");
        assert_eq!(last(&a), "FilletCorners: 4 corners filleted");
        assert_eq!(curve_of(&a, &n).order, 3);
        typed(&mut a, "Undo\n");
        assert_eq!(curve_of(&a, &n), square(10.0));
        select(&mut a, &[&n]);
        typed(&mut a, "FilletCorners\n6\n");
        assert!(last(&a).contains("4 skipped"), "{}", last(&a));
        assert_eq!(curve_of(&a, &n), square(10.0));
    }

    #[test]
    fn frame_to_frame_maps_top_to_front_and_offset_frames() {
        let top = crate::camera::CPLANE_TOP;
        let front = crate::camera::CPLANE_FRONT;
        let m = frame_to_frame(&top, &front);
        let p = crate::geom::apply(&m, [1.0, 2.0, 0.0]);
        for (u, v) in p.iter().zip([1.0, 0.0, 2.0]) {
            assert!((u - v).abs() < 1e-12, "{p:?}");
        }
        let named = [
            [5.0, 5.0, 5.0],
            [0.0, 1.0, 0.0],
            [-1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
        ];
        let p = crate::geom::apply(&frame_to_frame(&top, &named), [1.0, 2.0, 3.0]);
        for (u, v) in p.iter().zip([3.0, 6.0, 8.0]) {
            assert!((u - v).abs() < 1e-12, "{p:?}");
        }
    }

    #[test]
    fn remap_cplane_moves_a_point_top_to_front_as_one_undo_and_copies() {
        let mut a = app();
        let n = put(&mut a, Geometry::Point([1.0, 2.0, 0.0]));
        select(&mut a, &[&n]);
        typed(&mut a, "RemapCPlane\nFront\n");
        assert_eq!(last(&a), "RemapCPlane: 1 object remapped");
        assert_eq!(
            a.shapec_object(&n).unwrap().geometry,
            Geometry::Point([1.0, 0.0, 2.0])
        );
        typed(&mut a, "Undo\n");
        assert_eq!(
            a.shapec_object(&n).unwrap().geometry,
            Geometry::Point([1.0, 2.0, 0.0])
        );
        select(&mut a, &[&n]);
        typed(&mut a, "RemapCPlane\nCopy\nFront\n");
        assert_eq!(a.scene.doc.objects.len(), 2);
        select(&mut a, &[&n]);
        typed(&mut a, "RemapCPlane\nTop\n");
        assert!(last(&a).contains("nothing moved"), "{}", last(&a));
        select(&mut a, &[&n]);
        typed(&mut a, "RemapCPlane\nNoSuchPlane\n");
        assert!(a
            .hud
            .cmd
            .transcript()
            .join("\n")
            .contains("no CPlane named"));
    }

    /// Reference help: RemapCPlane Copy=Yes copies keep colour and name.
    #[test]
    fn remap_cplane_copy_keeps_colour_and_name() {
        let mut a = app();
        let n = put(&mut a, Geometry::Point([1.0, 2.0, 0.0]));
        let id = hd::Id(a.scene.doc.objects[0].id);
        let auth = a.history.authority.as_mut().unwrap();
        let mut object = auth.doc.object(id).unwrap().clone();
        object.attributes.color_source = 1;
        object.attributes.color = [200, 30, 40, 255];
        object.attributes.name = "Red".into();
        let mut tx = auth.doc.begin("Set up");
        tx.replace_object(object).unwrap();
        tx.commit();
        a.history.refresh(&mut a.scene.doc).unwrap();
        a.scene.rebuild();
        select(&mut a, &[&n]);
        typed(&mut a, "RemapCPlane\nCopy\nFront\n");
        assert_eq!(last(&a), "RemapCPlane: 1 object copied");
        assert_eq!(a.scene.doc.objects.len(), 2);
        let copy = hd::Id(a.scene.doc.objects[1].id);
        let auth = a.history.authority.as_ref().unwrap();
        let at = &auth.doc.object(copy).unwrap().attributes;
        assert_eq!((at.color_source, at.color), (1, [200, 30, 40, 255]));
        assert_eq!(at.name, "Red");
        assert_eq!(
            a.scene.doc.objects[1].geometry,
            Geometry::Point([1.0, 0.0, 2.0])
        );
    }

    #[cfg(feature = "exact")]
    fn kinds(s: &crate::exact::Source) -> std::collections::BTreeMap<u32, usize> {
        let d = crate::exact::tessellate("t", s, 0.01).unwrap();
        let mut m = std::collections::BTreeMap::new();
        for f in &d.faces {
            *m.entry(f.surface_type).or_default() += 1;
        }
        m
    }

    #[cfg(feature = "exact")]
    fn volume(s: &crate::exact::Source) -> f64 {
        let d = crate::exact::tessellate("t", s, 0.001).unwrap();
        let mut v = 0.0;
        for f in &d.faces {
            for t in &f.triangles {
                let [a, b, c] = t.map(|i| f.vertices[i as usize]);
                v += dot(a, cross(b, c)) / 6.0;
            }
        }
        v.abs()
    }

    #[cfg(feature = "exact")]
    fn hole_setup(a: &mut App, profile: NurbsCurve) -> (String, String) {
        let b = put(
            a,
            Geometry::Solid(crate::exact::Source::Recipe(
                r#"{"kind":"box","dx":10,"dy":10,"dz":10}"#.into(),
            )),
        );
        let (lo, _) = crate::exact::tight_bounds(match &a.shapec_object(&b).unwrap().geometry {
            Geometry::Solid(s) => s,
            _ => unreachable!(),
        })
        .unwrap();
        assert_eq!(lo, [0.0; 3], "box recipe corner");
        let c = put(a, Geometry::Curve(profile));
        (b, c)
    }

    #[cfg(feature = "exact")]
    fn solid_of(a: &App) -> crate::exact::Source {
        a.scene
            .doc
            .objects
            .iter()
            .find_map(|o| match &o.geometry {
                Geometry::Solid(s) => Some(s.clone()),
                _ => None,
            })
            .unwrap()
    }

    #[cfg(feature = "exact")]
    fn circle(c: P3, r: f64) -> NurbsCurve {
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let pts = [
            (1.0, 0.0, 1.0),
            (1.0, 1.0, w),
            (0.0, 1.0, 1.0),
            (-1.0, 1.0, w),
            (-1.0, 0.0, 1.0),
            (-1.0, -1.0, w),
            (0.0, -1.0, 1.0),
            (1.0, -1.0, w),
            (1.0, 0.0, 1.0),
        ];
        let mut cvs = Vec::new();
        for (x, y, wt) in pts {
            cvs.extend_from_slice(&[(c[0] + r * x) * wt, (c[1] + r * y) * wt, c[2] * wt, wt]);
        }
        NurbsCurve {
            order: 3,
            knots: vec![0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0],
            cvs,
            rational: true,
        }
    }

    /// A circle through a 10 box: 7 exact faces {PLANE:6, CYLINDER:1}, volume
    /// 1000 - pi r^2 10, the box replaced as ONE Undo record.
    #[cfg(feature = "exact")]
    #[test]
    fn make_hole_through_is_one_cylinder_face_and_one_undo() {
        let mut a = app();
        let (b, c) = hole_setup(&mut a, circle([5.0, 5.0, 10.0], 1.0));
        select(&mut a, &[&c]);
        typed(&mut a, "MakeHole\n");
        let k = a.pick_object_named_for_test(&b);
        a.scene.selected.clear();
        a.shapec_pick_for_test(k);
        typed(&mut a, "\n");
        assert_eq!(last(&a), "MakeHole: 1 hole cut");
        let s = solid_of(&a);
        assert!(matches!(&s, crate::exact::Source::Recipe(j) if j.contains("\"boolean\"")));
        assert_eq!(kinds(&s), [(0, 6), (1, 1)].into_iter().collect());
        let v = volume(&s);
        let want = 1000.0 - std::f64::consts::PI * 10.0;
        assert!((v - want).abs() < 0.05, "{v} vs {want}");
        typed(&mut a, "Undo\n");
        assert_eq!(kinds(&solid_of(&a)), [(0, 6)].into_iter().collect());
    }

    /// A square pocket 3 deep from the top: volume 1000 - 4*3, planar faces only.
    #[cfg(feature = "exact")]
    #[test]
    fn make_hole_blind_square_pocket_has_the_exact_volume() {
        let mut a = app();
        let sq = crate::geom::polyline(&[
            [4.0, 4.0, 10.0],
            [6.0, 4.0, 10.0],
            [6.0, 6.0, 10.0],
            [4.0, 6.0, 10.0],
            [4.0, 4.0, 10.0],
        ]);
        let (b, c) = hole_setup(&mut a, sq);
        select(&mut a, &[&c]);
        typed(&mut a, "MakeHole\n");
        let k = a.pick_object_named_for_test(&b);
        a.shapec_pick_for_test(k);
        typed(&mut a, "3\n");
        assert_eq!(last(&a), "MakeHole: 1 hole cut");
        let s = solid_of(&a);
        let v = volume(&s);
        assert!((v - 988.0).abs() < 1e-6, "{v}");
        assert_eq!(kinds(&s), [(0, 11)].into_iter().collect());
    }

    #[cfg(feature = "exact")]
    #[test]
    fn make_hole_that_misses_is_reported_and_changes_nothing() {
        let mut a = app();
        let (b, c) = hole_setup(&mut a, circle([50.0, 50.0, 10.0], 1.0));
        select(&mut a, &[&c]);
        typed(&mut a, "MakeHole\n");
        let k = a.pick_object_named_for_test(&b);
        a.shapec_pick_for_test(k);
        typed(&mut a, "\n");
        assert!(last(&a).contains("misses"), "{}", last(&a));
        assert!(a.shapec_object(&b).is_some());
    }

    #[cfg(feature = "exact")]
    fn inspect(s: &crate::exact::Source) -> crate::exact::Inspection {
        crate::exact::inspect_brep(&crate::exact::brep_bytes(s).unwrap()).unwrap()
    }

    #[cfg(feature = "exact")]
    fn boss_on_box(a: &mut App, profile: NurbsCurve, opts: &[&str]) -> String {
        let (b, c) = hole_setup(a, profile);
        select(a, &[&c]);
        typed(a, "Boss\n");
        for o in opts {
            typed(a, &format!("{o}\n"));
        }
        typed(a, "\n");
        let k = a.pick_object_named_for_test(&b);
        a.shapec_pick_solid_for_test(k);
        last(a)
    }

    /// A circle r=2 at z=15 over a 10 box: a boss down to the top face, {PLANE:7,
    /// CYLINDER:1}, airtight, volume 1000 + pi 4 5, a recipe tree; ONE Undo.
    #[cfg(feature = "exact")]
    #[test]
    fn boss_from_a_circle_above_a_box_is_exact_and_one_undo() {
        let mut a = app();
        let msg = boss_on_box(&mut a, circle([5.0, 5.0, 15.0], 2.0), &[]);
        assert_eq!(msg, "Boss: 1 boss built");
        let s = solid_of(&a);
        assert!(matches!(&s, crate::exact::Source::Recipe(j) if j.contains("\"UNION\"")));
        assert_eq!(kinds(&s), [(0, 7), (1, 1)].into_iter().collect());
        let i = inspect(&s);
        assert_eq!(i.airtight, 1);
        let want = 1000.0 + std::f64::consts::PI * 4.0 * 5.0;
        assert!((i.volume - want).abs() < 1e-6, "{} vs {want}", i.volume);
        typed(&mut a, "Undo\n");
        assert_eq!(kinds(&solid_of(&a)), [(0, 6)].into_iter().collect());
    }

    /// A circle r=2 at z=5 inside the box: a blind hole up through the top, volume
    /// 1000 - pi 4 5, {PLANE:7, CYLINDER:1}, airtight.
    #[cfg(feature = "exact")]
    #[test]
    fn boss_from_a_circle_inside_the_box_cuts_a_blind_hole() {
        let mut a = app();
        let msg = boss_on_box(&mut a, circle([5.0, 5.0, 5.0], 2.0), &[]);
        assert_eq!(msg, "Boss: 1 hole cut");
        let s = solid_of(&a);
        assert_eq!(kinds(&s), [(0, 7), (1, 1)].into_iter().collect());
        let i = inspect(&s);
        assert_eq!(i.airtight, 1);
        let want = 1000.0 - std::f64::consts::PI * 4.0 * 5.0;
        assert!((i.volume - want).abs() < 1e-6, "{} vs {want}", i.volume);
    }

    /// Tapered 5 degrees: the boss side is a CONE face, airtight, and it widens toward
    /// the box (more volume than the straight boss).
    #[cfg(feature = "exact")]
    #[test]
    fn tapered_boss_has_a_cone_face() {
        let mut a = app();
        let msg = boss_on_box(&mut a, circle([5.0, 5.0, 15.0], 2.0), &["Mode=Tapered"]);
        assert_eq!(msg, "Boss: 1 boss built");
        let s = solid_of(&a);
        let k = kinds(&s);
        assert_eq!(k.get(&2), Some(&1), "{k:?}");
        assert_eq!(k.get(&1), None, "{k:?}");
        let i = inspect(&s);
        assert_eq!(i.airtight, 1);
        assert!(
            i.volume > 1000.0 + std::f64::consts::PI * 20.0 + 1e-3,
            "{}",
            i.volume
        );
    }

    #[cfg(feature = "exact")]
    #[test]
    fn boss_refuses_an_open_curve_and_changes_nothing() {
        let mut a = app();
        let open = crate::geom::polyline(&[[1.0, 1.0, 15.0], [3.0, 1.0, 15.0], [3.0, 3.0, 15.0]]);
        let msg = boss_on_box(&mut a, open, &[]);
        assert!(msg.contains("not a closed planar curve"), "{msg}");
        assert_eq!(kinds(&solid_of(&a)), [(0, 6)].into_iter().collect());
    }

    #[cfg(feature = "exact")]
    fn fin_on(a: &mut App, surface: Geometry, curve: NurbsCurve, height: &str) -> String {
        fin_on_then(a, surface, curve, height, "")
    }

    #[cfg(feature = "exact")]
    fn fin_on_then(
        a: &mut App,
        surface: Geometry,
        curve: NurbsCurve,
        height: &str,
        end: &str,
    ) -> String {
        let s = put(a, surface);
        let c = put(a, Geometry::Curve(curve));
        select(a, &[&c]);
        typed(a, "Fin\n");
        let k = a.pick_object_named_for_test(&s);
        a.shapec_pick_solid_for_test(k);
        typed(a, &format!("{height}\n{end}\n"));
        last(a)
    }

    #[cfg(feature = "exact")]
    fn last_face(a: &App) -> crate::document::Face {
        match &a.scene.doc.objects.last().unwrap().geometry {
            Geometry::Brep { faces, .. } => faces[0].clone(),
            g => panic!("{g:?}"),
        }
    }

    #[cfg(feature = "exact")]
    fn offset_on(a: &mut App, surface: Geometry, curve: NurbsCurve, answer: &str) -> String {
        let s = put(a, surface);
        let c = put(a, Geometry::Curve(curve));
        select(a, &[&c]);
        typed(a, "OffsetCrvOnSrf\n");
        let k = a.pick_object_named_for_test(&s);
        a.shapec_pick_solid_for_test(k);
        typed(a, answer);
        last(a)
    }

    #[cfg(feature = "exact")]
    fn curve_cvs(g: &Geometry) -> Vec<P3> {
        match g {
            Geometry::Curve(c) => c
                .cvs
                .chunks_exact(4)
                .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
                .collect(),
            g => panic!("{g:?}"),
        }
    }

    /// OffsetCrvOnSrf (#1638): a line on a plane offset 2 -> the exact parallel line at
    /// distance 2 in the plane; BothSides adds two; ONE Undo step each.
    #[cfg(feature = "exact")]
    #[test]
    fn offset_crv_on_srf_on_a_plane_is_the_exact_parallel_line() {
        let plane = || {
            Geometry::Solid(crate::exact::Source::Recipe(
            r#"{"kind":"extrusion","profile":{"ctype":"polyline","points":[[-10,-10,0],[10,-10,0]]},"dir":[0,20,0],"both":false,"solid":false}"#.into(),
        ))
        };
        let line = crate::geom::polyline(&[[0.0, 0.0, 0.0], [4.0, 0.0, 0.0]]);
        let mut a = app();
        let n = a.scene.doc.objects.len();
        assert_eq!(
            offset_on(&mut a, plane(), line.clone(), "2\n"),
            "OffsetCrvOnSrf: 1 offset curve made"
        );
        assert_eq!(a.scene.doc.objects.len(), n + 3);
        let p = curve_cvs(&a.scene.doc.objects.last().unwrap().geometry);
        assert_eq!(p.len(), 2);
        assert!(
            p.iter()
                .all(|q| q[2].abs() < 1e-12 && (q[1].abs() - 2.0).abs() < 1e-12),
            "{p:?}"
        );
        assert_eq!((p[0][0], p[1][0]), (0.0, 4.0));
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), n + 2, "ONE Undo step");

        let mut b = app();
        let n = b.scene.doc.objects.len();
        assert_eq!(
            offset_on(&mut b, plane(), line, "BothSides=Yes\n2\n"),
            "OffsetCrvOnSrf: 2 offset curves made"
        );
        assert_eq!(b.scene.doc.objects.len(), n + 4);
        let ys: Vec<f64> = b.scene.doc.objects[n + 2..]
            .iter()
            .map(|o| curve_cvs(&o.geometry)[0][1])
            .collect();
        assert!(ys.contains(&2.0) && ys.contains(&-2.0), "{ys:?}");
        typed(&mut b, "Undo\n");
        assert_eq!(b.scene.doc.objects.len(), n + 2, "both in ONE Undo step");
    }

    /// The circle isocurve at z = 2 of a cylinder offset 3 along the axis -> the exact
    /// isocurve at z = 5 or -1 (the side by the surface normal); off the edge is refused.
    #[cfg(feature = "exact")]
    #[test]
    fn offset_crv_on_srf_moves_a_cylinder_isocurve_exactly() {
        let cyl = || {
            Geometry::Solid(crate::exact::Source::Recipe(
            r#"{"kind":"extrusion","profile":{"ctype":"circle","center":[0,0,0],"normal":[0,0,1],"radius":5},"dir":[0,0,10],"both":false,"solid":false}"#.into(),
        ))
        };
        let iso = circle([0.0, 0.0, 2.0], 5.0);
        let mut a = app();
        // A point above the curve chooses the +z side at distance 3.
        let msg = offset_on(&mut a, cyl(), iso.clone(), "3\n");
        // The side of a plain distance follows the surface normal; whichever it is, the
        // other side (z = -1) is past the edge, so one of 3 / -3 succeeds exactly.
        let msg = if msg == "OffsetCrvOnSrf: 1 offset curve made" {
            msg
        } else {
            assert!(msg.contains("reaches the surface edge"), "{msg}");
            let mut b = app();
            let m = offset_on(&mut b, cyl(), iso.clone(), "-3\n");
            a = b;
            m
        };
        assert_eq!(msg, "OffsetCrvOnSrf: 1 offset curve made");
        let got = curve_cvs(&a.scene.doc.objects.last().unwrap().geometry);
        let want = curve_cvs(&Geometry::Curve(iso.clone()));
        assert_eq!(got.len(), want.len());
        for (g, w) in got.iter().zip(&want) {
            assert!(
                (g[0] - w[0]).abs() < 1e-12 && (g[1] - w[1]).abs() < 1e-12,
                "{g:?}"
            );
            assert!((g[2] - 5.0).abs() < 1e-12, "{g:?}");
        }
        // The side point picks +z explicitly.
        let mut c = app();
        assert_eq!(
            offset_on(&mut c, cyl(), iso, "5,0,4\n"),
            "OffsetCrvOnSrf: 1 offset curve made"
        );
        let got = curve_cvs(&c.scene.doc.objects.last().unwrap().geometry);
        assert!(got.iter().all(|g| (g[2] - 3.0).abs() < 1e-12), "{got:?}");
    }

    /// A line on the XY plane, height 3, Normal: the vertical 4 x 3 rectangle.
    #[cfg(feature = "exact")]
    #[test]
    fn fin_on_a_plane_is_the_vertical_rectangle() {
        let mut a = app();
        let plane = Geometry::Solid(crate::exact::Source::Recipe(
            r#"{"kind":"extrusion","profile":{"ctype":"polyline","points":[[-10,-10,0],[10,-10,0]]},"dir":[0,20,0],"both":false,"solid":false}"#.into(),
        ));
        let line = crate::geom::polyline(&[[0.0, 0.0, 0.0], [4.0, 0.0, 0.0]]);
        assert_eq!(fin_on(&mut a, plane, line, "3"), "Fin: 1 fin built");
        let f = last_face(&a);
        assert!(f.planar);
        let p: Vec<f64> = f
            .surface
            .cvs
            .chunks_exact(4)
            .flat_map(|h| [h[0], h[1], h[2].abs()])
            .collect();
        assert_eq!(
            p,
            [0.0, 0.0, 0.0, 0.0, 0.0, 3.0, 4.0, 0.0, 0.0, 4.0, 0.0, 3.0]
        );
        typed(&mut a, "Undo\n");
        assert!(matches!(
            a.scene.doc.objects.last().unwrap().geometry,
            Geometry::Curve(_)
        ));
    }

    /// A circle isocurve r=5 of a cylinder, height 1 outward, Normal: the exact planar annulus
    /// between r=5 and r=6 in z=0 (every top CV the base CV scaled 6/5 about the axis).
    #[cfg(feature = "exact")]
    #[test]
    fn fin_on_a_cylinder_isocurve_is_the_exact_annulus() {
        let mut a = app();
        let cyl = Geometry::Solid(crate::exact::Source::Recipe(
            r#"{"kind":"extrusion","profile":{"ctype":"circle","center":[0,0,0],"normal":[0,0,1],"radius":5},"dir":[0,0,10],"both":false,"solid":false}"#.into(),
        ));
        // MEASURED: this extruded surface's normal points toward its axis, so the fin
        // out to r=6 is height -1 along it.
        let msg = fin_on(&mut a, cyl, circle([0.0, 0.0, 0.0], 5.0), "-1");
        assert_eq!(msg, "Fin: 1 fin built");
        let f = last_face(&a);
        assert!(f.planar);
        let cv: Vec<&[f64]> = f.surface.cvs.chunks_exact(4).collect();
        for pair in cv.chunks_exact(2) {
            let (b, t) = (pair[0], pair[1]);
            assert_eq!(b[3], t[3]);
            for k in 0..2 {
                assert!((t[k] - 1.2 * b[k]).abs() < 1e-9, "{b:?} {t:?}");
            }
            assert!(t[2].abs() < 1e-12 && b[2].abs() < 1e-12);
        }
    }

    #[cfg(feature = "exact")]
    #[test]
    fn fin_tapers_to_a_typed_end_height_or_a_picked_location() {
        let plane = || {
            Geometry::Solid(crate::exact::Source::Recipe(
                r#"{"kind":"extrusion","profile":{"ctype":"polyline","points":[[-10,-10,0],[10,-10,0]]},"dir":[0,20,0],"both":false,"solid":false}"#.into(),
            ))
        };
        let line = || crate::geom::polyline(&[[0.0, 0.0, 0.0], [4.0, 0.0, 0.0]]);
        let tops = |a: &App| -> Vec<f64> {
            last_face(a)
                .surface
                .cvs
                .chunks_exact(8)
                .map(|r| r[6])
                .collect()
        };
        let mut a = app();
        assert_eq!(
            fin_on_then(&mut a, plane(), line(), "1", "3"),
            "Fin: 1 fin built"
        );
        let t = tops(&a);
        let sign = t[0].signum();
        assert_eq!(
            t,
            vec![sign, 3.0 * sign],
            "height 1 at the start, 3 at the end"
        );
        // A location at the middle, height 2 there: the end is at 3 too.
        let mut a = app();
        let pick = format!("2,0,{}", 2.0 * sign);
        assert_eq!(
            fin_on_then(&mut a, plane(), line(), "1", &pick),
            "Fin: 1 fin built"
        );
        assert_eq!(tops(&a), vec![sign, 3.0 * sign]);
        // SetBasePoint: two points 5 apart give height 5, Enter keeps it uniform.
        let mut a = app();
        let msg = fin_on_then(&mut a, plane(), line(), "SetBasePoint\n0,0,0\n3,4,0", "");
        assert_eq!(msg, "Fin: 1 fin built");
        assert_eq!(
            tops(&a).iter().map(|z| z.abs()).collect::<Vec<_>>(),
            vec![5.0, 5.0]
        );
    }

    #[cfg(feature = "exact")]
    #[test]
    fn fin_refuses_a_curve_off_the_surface() {
        let mut a = app();
        let plane = Geometry::Solid(crate::exact::Source::Recipe(
            r#"{"kind":"extrusion","profile":{"ctype":"polyline","points":[[-10,-10,0],[10,-10,0]]},"dir":[0,20,0],"both":false,"solid":false}"#.into(),
        ));
        let n = a.scene.doc.objects.len();
        let line = crate::geom::polyline(&[[0.0, 0.0, 2.0], [4.0, 0.0, 2.0]]);
        let msg = fin_on(&mut a, plane, line, "3");
        assert!(msg.contains("does not lie on the surface"), "{msg}");
        assert_eq!(a.scene.doc.objects.len(), n + 2);
    }

    /// IntersectSelf on a bow tie adds ONE point; two separate crossing lines add none.
    #[test]
    fn intersect_self_marks_own_crossings_only() {
        let mut a = app();
        let bow = put(
            &mut a,
            Geometry::Curve(crate::geom::polyline(&[
                [0., 0., 0.],
                [2., 2., 0.],
                [2., 0., 0.],
                [0., 2., 0.],
            ])),
        );
        select(&mut a, &[&bow]);
        typed(&mut a, "IntersectSelf\n");
        assert_eq!(last(&a), "IntersectSelf: found 1 result");
        assert!(
            matches!(a.scene.doc.objects.last().unwrap().geometry, Geometry::Point(p) if (p[0] - 1.0).abs() < 1e-9)
        );
        let mut b = app();
        let l1 = put(
            &mut b,
            Geometry::Curve(crate::geom::polyline(&[[0., 0., 0.], [2., 2., 0.]])),
        );
        let l2 = put(
            &mut b,
            Geometry::Curve(crate::geom::polyline(&[[0., 2., 0.], [2., 0., 0.]])),
        );
        typed(&mut b, "IntersectSelf\n");
        let (k1, k2) = (
            b.pick_object_named_for_test(&l1),
            b.pick_object_named_for_test(&l2),
        );
        b.shapec_pick_curves_for_test(vec![l1, l2]);
        let _ = (k1, k2);
        typed(&mut b, "\n");
        assert_eq!(last(&b), "IntersectSelf: found 0 results");
        assert_eq!(b.scene.doc.objects.len(), 2);
    }
}
