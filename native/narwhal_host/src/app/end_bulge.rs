//! SPDX-License-Identifier: GPL-3.0-or-later
//! EndBulge (#1645): reshape a curve near one end while its end keeps its position and,
//! as `Continuity` says, its tangent and curvature. Picks repeat until Enter, and the whole
//! session is ONE Undo step (Esc leaves the curve as it was).
//! The new location may be typed, clicked, or the picked place may be DRAGGED: the press
//! picks it, the curve previews through the cursor, the release is the edit.
//!
//! Surface EndBulge: an untrimmed NURBS surface is edited at the edge nearest the picked
//! place the same exact way -- the first 1, 2 or 3 control-point ROWS at that edge stay
//! (with the knots and weights unchanged that keeps the edge, its cross-boundary tangent
//! and its cross-boundary curvature exactly: G0/G1/G2), and the first free row moves
//! rigidly by `(target - S(u, v)) / sum_j R_kj(u, v)` so the picked place lands exactly on
//! the target. Trimmed surfaces, polysurfaces and solids are refused by name; a surface
//! with too few rows across the edge is refused (degree raising of a surface is not
//! implemented yet).
//! OURS (surface): the edge edited is the one nearest the picked place in normalized
//! parameter; the picked place is the exact closest point of the surface (or the exact
//! ray hit of a click); the surface preview is drawn as isocurves.
//!
//! Exact NURBS edit, never a refit: `Continuity1`/`Continuity2` (each end's own
//! `Position|Tangency|Curvature`; a bare `Continuity` is not an option) keep the
//! first 1, 2 or 3 control points at that end where they are (with the knots unchanged
//! that keeps the end point, end derivative and end second derivative exactly), and the
//! first free control point `P_k` moves by `(target - C(t)) / R_k(t)` -- `R_k` the curve's
//! own (rational) basis function at the picked parameter -- so the picked place lands
//! exactly on the target. A curve with too few control points for that (the free point
//! would be the other end) is first raised in degree by exact Bezier degree elevation;
//! a multi-span curve that would need that is refused by name.
//!
//! OURS: the end edited is the one nearer (in parameter) to the picked place; the picked
//! place is the exact nearest point of the curve; prompts and wording; closed curves are
//! refused.
use super::bend::New;
use super::*;
use crate::document::NurbsSurface;
use narwhal_pure_core::coords_message::py_format_g;

const CONTINUITY: [&str; 3] = ["Position", "Tangency", "Curvature"];
/// PreserveOtherEnd (MEASURED endbulge.htm: "Maintains the specified continuity at the
/// other end"; None, Position, Tangency, Curvature): control points kept at the other end.
const PRESERVE: [&str; 4] = ["None", "Position", "Tangency", "Curvature"];

/// The option, the edited curve so far and the pick in progress.
pub(super) struct Session {
    /// Control points kept at each end, less one (0 Position, 1 Tangency, 2 Curvature):
    /// `Continuity1` at the curve's start (a surface's start edge in either direction),
    /// `Continuity2` at its end (MEASURED, help EndBulge: "the continuity for each end").
    continuity: [usize; 2],
    /// PreserveOtherEnd as an index into [`PRESERVE`] (OURS default Position, what the
    /// edit always kept before the option).
    preserve: usize,
    /// The curve after this session's edits (none until the first edit).
    work: Option<NurbsCurve>,
    /// The picked place's parameter on `work`, once picked.
    at: Option<f64>,
    edits: usize,
    /// Where (in the window) the press that picked the place was, while it is held: its
    /// release away from there is the new location (dragging the point).
    pub(super) press: Option<[f64; 2]>,
    /// The picked object is an untrimmed surface (not a curve).
    pub(super) srf: bool,
    /// The surface after this session's edits (none until the first edit).
    srf_work: Option<NurbsSurface>,
    /// The picked place's (u, v) on the surface, once picked.
    uv: Option<[f64; 2]>,
    /// The area along the edge (MEASURED endbulge.htm "Pick the start of the area on the
    /// edge to edit, or press Enter to edit entire edge. Pick the end of the area."):
    /// `Some(picks)` while it is being picked (edge parameters so far), `None` once
    /// decided; `range` is the decided area (none: the entire edge).
    area: Option<Vec<f64>>,
    range: Option<[f64; 2]>,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            continuity: [2, 2],
            preserve: 1,
            work: None,
            at: None,
            edits: 0,
            press: None,
            srf: false,
            srf_work: None,
            uv: None,
            area: None,
            range: None,
        }
    }
}

impl Session {
    pub(super) fn options(&self) -> Vec<String> {
        vec![
            format!("Continuity1={}", CONTINUITY[self.continuity[0]]),
            format!("Continuity2={}", CONTINUITY[self.continuity[1]]),
            format!("PreserveOtherEnd={}", PRESERVE[self.preserve]),
        ]
    }

    /// Control points kept at the end nearer the picked place (`at_end`: the end, not
    /// the start).
    fn keep(&self, at_end: bool) -> usize {
        self.continuity[usize::from(at_end)] + 1
    }

    pub(super) fn picked(&self) -> bool {
        self.at.is_some() || self.uv.is_some()
    }

    /// `Continuity1` / `Continuity2` (MEASURED, help EndBulge: "the continuity for each
    /// end"). Any other name, such as a bare `Continuity`, is not an option: the command
    /// line answers `Unknown answer` and keeps the values (as every curve tool does).
    pub(super) fn set(&mut self, opt: &str, value: Option<String>) -> Result<(), String> {
        if opt.eq_ignore_ascii_case("PreserveOtherEnd") {
            self.preserve = match &value {
                None => (self.preserve + 1) % PRESERVE.len(),
                Some(v) => PRESERVE
                    .iter()
                    .position(|c| c.eq_ignore_ascii_case(v))
                    .ok_or(format!(
                        "{opt}: answer None, Position, Tangency or Curvature"
                    ))?,
            };
            return Ok(());
        }
        let ends: &[usize] = match opt.to_ascii_lowercase().as_str() {
            "continuity1" => &[0],
            "continuity2" => &[1],
            _ => return Err(format!("{opt} is not an option here")),
        };
        for &e in ends {
            self.continuity[e] = match &value {
                None => (self.continuity[e] + 1) % CONTINUITY.len(),
                Some(v) => CONTINUITY
                    .iter()
                    .position(|c| c.eq_ignore_ascii_case(v))
                    .ok_or(format!("{opt}: answer Position, Tangency or Curvature"))?,
            };
        }
        Ok(())
    }

    /// The curve as it would be with the picked place moved onto `cursor` (the live
    /// preview while choosing the new location or dragging), else the edits so far.
    pub(super) fn previewed(
        &self,
        base: Option<NurbsCurve>,
        cursor: Option<P3>,
    ) -> Option<NurbsCurve> {
        if let (Some(t), Some(q), Some(c)) = (self.at, cursor, base.as_ref()) {
            if let Ok(e) = end_bulged(c, t, q, self.keep(at_end(c, t)), self.preserve) {
                return Some(e);
            }
        }
        self.work.clone()
    }

    /// Display of the edited curve (sampled for the viewport only).
    pub(super) fn wires(&self, base: Option<NurbsCurve>, cursor: Option<P3>) -> Vec<Vec<P3>> {
        let previewed = self.previewed(base, cursor);
        let Some(n) = previewed.as_ref().and_then(nurbs) else {
            return Vec::new();
        };
        let (a, b) = n.domain();
        vec![(0..=200)
            .map(|i| n.point(a + (b - a) * f64::from(i) / 200.0))
            .collect()]
    }
}

/// Exact degree elevation of a single-span (Bezier) curve, in homogeneous coordinates.
pub(super) fn elevated(c: &NurbsCurve) -> Option<NurbsCurve> {
    let n = c.cvs.len() / 4;
    if n != c.order {
        return None;
    }
    let p = c.order - 1;
    let (a, b) = (c.knots[0], c.knots[c.knots.len() - 1]);
    let h: Vec<&[f64]> = c.cvs.chunks_exact(4).collect();
    let mut cvs = Vec::with_capacity(4 * (n + 1));
    for i in 0..=n {
        let s = i as f64 / (p + 1) as f64;
        cvs.extend((0..4).map(|k| {
            let prev = if i > 0 { h[i - 1][k] } else { 0.0 };
            let this = if i < n { h[i][k] } else { 0.0 };
            s * prev + (1.0 - s) * this
        }));
    }
    let mut knots = vec![a; p + 1];
    knots.extend(vec![b; p + 1]);
    Some(NurbsCurve {
        order: c.order + 1,
        knots,
        cvs,
        rational: c.rational,
    })
}

/// True when parameter `t` is nearer `c`'s end than its start (the end EndBulge edits).
fn at_end(c: &NurbsCurve, t: f64) -> bool {
    nurbs(c).is_some_and(|n| {
        let (a, b) = n.domain();
        t - a > b - t
    })
}

/// `c` with the place at parameter `t` moved onto `target`, keeping `keep` control points
/// at the end nearer `t` fixed.
pub(super) fn end_bulged(
    c: &NurbsCurve,
    t: f64,
    target: P3,
    keep: usize,
    other: usize,
) -> Result<NurbsCurve, String> {
    if is_closed(c) {
        return Err("is closed; EndBulge needs an open curve".into());
    }
    let n0 = nurbs(c).ok_or("is not a valid curve")?;
    let (a, b) = n0.domain();
    let at_start = t - a <= b - t;
    let mut c = c.clone();
    // The moved point must not be one the other end keeps (`other` of them).
    while c.cvs.len() / 4 < keep + 1 + other {
        c = elevated(&c).ok_or(
            "has too few control points to keep its end like this, and raising the degree \
             of a curve of several spans is not implemented yet",
        )?;
    }
    let count = c.cvs.len() / 4;
    let j = if at_start { keep } else { count - 1 - keep };
    let n = nurbs(&c).ok_or("is not a valid curve")?;
    let from = n.point(t);
    // R_j(t): how far the place moves when control point j moves by 1 along x.
    let mut cvs = c.cvs.clone();
    cvs[4 * j] += cvs[4 * j + 3];
    let r = Nurbs::new(c.order, &c.knots, &cvs, c.rational)
        .ok_or("is not a valid curve")?
        .point(t)[0]
        - from[0];
    if r.abs() < 1e-9 {
        return Err(
            "cannot bulge there: the picked place is too far from the end for the first free \
             control point to move it"
                .into(),
        );
    }
    let mut cvs = c.cvs.clone();
    let w = cvs[4 * j + 3];
    for k in 0..3 {
        cvs[4 * j + k] += w * (target[k] - from[k]) / r;
    }
    Ok(NurbsCurve { cvs, ..c })
}

/// A surface's domain in direction `dir` (openNURBS knots).
fn srf_domain(s: &NurbsSurface, dir: usize) -> (f64, f64) {
    let k = &s.knots[dir];
    (k[s.order[dir] - 2], k[s.count[dir] - 1])
}

/// The surface point at `(u, v)`.
pub(super) fn srf_point(s: &NurbsSurface, u: f64, v: f64) -> Option<P3> {
    crate::tess::surface_grid(s, &[u], &[v]).map(|g| g[0][0])
}

/// The edge nearest `uv` in normalized parameter: `(dir, end)` -- the edge where
/// parameter `dir` is at its start (`end` 0) or end (1).
pub(super) fn srf_edge(s: &NurbsSurface, uv: [f64; 2]) -> (usize, usize) {
    let mut best = (0, 0, f64::INFINITY);
    for (dir, &at) in uv.iter().enumerate() {
        let (a, b) = srf_domain(s, dir);
        let f = (at - a) / (b - a);
        for (end, d) in [(0, f), (1, 1.0 - f)] {
            if d < best.2 {
                best = (dir, end, d);
            }
        }
    }
    (best.0, best.1)
}

/// The CV indices of row `r` across direction `dir` (all CVs with index `r` in `dir`).
fn srf_row(s: &NurbsSurface, dir: usize, r: usize) -> Vec<usize> {
    let [_, nv] = s.count;
    (0..s.count[1 - dir])
        .map(|k| if dir == 0 { r * nv + k } else { k * nv + r })
        .collect()
}

/// `s` with the place at `uv` moved onto `target`, keeping `keep` control-point rows at
/// the edge nearest `uv` fixed (knots and weights untouched).
pub(super) fn srf_end_bulged(
    s: &NurbsSurface,
    uv: [f64; 2],
    target: P3,
    keep: usize,
    other: usize,
    range: Option<[f64; 2]>,
) -> Result<NurbsSurface, String> {
    let (dir, end) = srf_edge(s, uv);
    let n = s.count[dir];
    if n < keep + 1 + other {
        return Err(format!(
            "has {n} control-point rows across that edge, too few to keep it like this \
             (raising the degree of a surface is not implemented yet)"
        ));
    }
    let at = |k: usize| {
        let h = &s.cvs[4 * k..4 * k + 4];
        [h[0] / h[3], h[1] / h[3], h[2] / h[3]]
    };
    let (first, last) = (srf_row(s, dir, 0), srf_row(s, dir, n - 1));
    if first
        .iter()
        .zip(&last)
        .all(|(&a, &b)| dist(at(a), at(b)) < 1e-12)
    {
        return Err("is closed across that edge; EndBulge needs an open edge".into());
    }
    let row = srf_row(s, dir, if end == 0 { keep } else { n - 1 - keep });
    let taper = srf_taper(s, 1 - dir, uv[1 - dir], range);
    let from = srf_point(s, uv[0], uv[1]).ok_or("is not a valid surface")?;
    // sum_j f_j R_j(u, v): how far the place moves when the row moves by f_j along x.
    let mut probe = s.clone();
    for (&k, f) in row.iter().zip(&taper) {
        probe.cvs[4 * k] += f * probe.cvs[4 * k + 3];
    }
    let r = srf_point(&probe, uv[0], uv[1]).ok_or("is not a valid surface")?[0] - from[0];
    if r.abs() < 1e-9 {
        return Err(
            "cannot bulge there: the picked place is too far from the edge for the first \
             free row of control points to move it"
                .into(),
        );
    }
    let mut out = s.clone();
    for (&k, f) in row.iter().zip(&taper) {
        let w = out.cvs[4 * k + 3];
        for c in 0..3 {
            out.cvs[4 * k + c] += f * w * (target[c] - from[c]) / r;
        }
    }
    Ok(out)
}

/// How much each control point along the edge (direction `along`) moves: 1 everywhere for
/// the entire edge; for an area `[a, b]` a hat in the control point's Greville abscissa,
/// 1 at the picked parameter `t` and tapering linearly to zero at each end of the area,
/// zero outside it (MEASURED endbulge.htm "the effect of the editing will taper off to
/// zero at each end of the region"; the linear hat in Greville abscissae is OURS). Only
/// control points move, so the result stays an exact NURBS surface.
pub(super) fn srf_taper(
    s: &NurbsSurface,
    along: usize,
    t: f64,
    range: Option<[f64; 2]>,
) -> Vec<f64> {
    let n = s.count[along];
    let Some([a, b]) = range else {
        return vec![1.0; n];
    };
    let p = s.order[along] - 1;
    let k = &s.knots[along];
    (0..n)
        .map(|i| {
            let g = k[i..i + p].iter().sum::<f64>() / p as f64;
            if g <= a || g >= b {
                0.0
            } else if g <= t {
                (g - a) / (t - a)
            } else {
                (b - g) / (b - t)
            }
        })
        .collect()
}

/// Isocurves of `s` for the preview (display only), with the two through `through` (the
/// picked place, so the preview passes through the cursor).
pub(super) fn srf_wires(s: &NurbsSurface, through: Option<[f64; 2]>) -> Vec<Vec<P3>> {
    let ((u0, u1), (v0, v1)) = (srf_domain(s, 0), srf_domain(s, 1));
    let lin = |a: f64, b: f64, n: u32| -> Vec<f64> {
        (0..=n)
            .map(|i| a + (b - a) * f64::from(i) / f64::from(n))
            .collect()
    };
    let (us, vs) = (lin(u0, u1, 64), lin(v0, v1, 64));
    let mut out = Vec::new();
    let (mut iso_u, mut iso_v) = (lin(u0, u1, 4), lin(v0, v1, 4));
    if let Some([u, v]) = through {
        iso_u.push(u);
        iso_v.push(v);
    }
    for u in iso_u {
        out.extend(crate::tess::surface_grid(s, &[u], &vs).map(|g| g[0].clone()));
    }
    for v in iso_v {
        if let Some(g) = crate::tess::surface_grid(s, &us, &[v]) {
            out.push(g.into_iter().map(|r| r[0]).collect());
        }
    }
    out
}

pub(super) fn surface_geometry(surface: NurbsSurface) -> Geometry {
    Geometry::Brep {
        faces: vec![crate::document::Face {
            surface,
            planar: false,
            outer_loop: Vec::new(),
            inner_loops: Vec::new(),
            uv_loops: Vec::new(),
        }],
        edges: Vec::new(),
    }
}

impl App {
    /// The untrimmed surface being edited (with this session's edits).
    fn end_bulge_surface(&self) -> Option<(hd::Id, NurbsSurface)> {
        let r = self.crv_tool.as_ref()?;
        let id = r.first?;
        if let Some(w) = &r.end_bulge.srf_work {
            return Some((id, w.clone()));
        }
        match self.geometry_of(id) {
            Some(Geometry::Brep { mut faces, edges })
                if crate::authority::surface_object(&faces, &edges) =>
            {
                Some((id, faces.remove(0).surface))
            }
            _ => None,
        }
    }

    /// The preview: the curve or surface as it would be with the picked place on the
    /// cursor, else the edits so far.
    pub(super) fn end_bulge_wires(&self, cursor: Option<P3>) -> Vec<Vec<P3>> {
        let Some(r) = self.crv_tool.as_ref() else {
            return Vec::new();
        };
        let s = &r.end_bulge;
        if !s.srf {
            return s.wires(self.end_bulge_base(), cursor);
        }
        if let (Some(uv), Some(q), Some((_, base))) = (s.uv, cursor, self.end_bulge_surface()) {
            let keep = s.keep(srf_edge(&base, uv).1 == 1);
            if let (None, Ok(e)) = (
                &s.area,
                srf_end_bulged(&base, uv, q, keep, s.preserve, s.range),
            ) {
                return srf_wires(&e, Some(uv));
            }
        }
        s.srf_work
            .as_ref()
            .map_or_else(Vec::new, |w| srf_wires(w, None))
    }

    /// A click on the surface being edited: the exact ray hit (the place picked there).
    pub(super) fn end_bulge_srf_hit(&self, x: f64, y: f64) -> Option<P3> {
        let (_, s) = self.end_bulge_surface()?;
        let (o, d) = self.view_camera(x, y)?.ray(x, y);
        let face = crate::document::Face {
            surface: s,
            planar: false,
            outer_loop: Vec::new(),
            inner_loops: Vec::new(),
            uv_loops: Vec::new(),
        };
        crate::app::step_geom::ray_hit(&face, o, d, 0.0).map(|h| h.point)
    }

    /// The place on the surface (its closest point to `q`), then where it goes.
    fn end_bulge_srf_point(&mut self, q: P3) -> Changed {
        let Some((id, srf)) = self.end_bulge_surface() else {
            return self.curve_tool_end("EndBulge: the surface is gone".into(), false);
        };
        let r = self.crv_tool.as_ref().expect("running");
        let Some(uv) = r.end_bulge.uv else {
            let found = narwhal_pure_core::nearest::closest_on_nurbs_surface(
                srf.order,
                srf.count,
                srf.knots.clone(),
                &srf.cvs,
                srf.rational,
                q,
                1e-9,
            );
            let Ok(c) = found else {
                let e = format!("EndBulge: no closest point on '{}'", self.label_of(id));
                return self.curve_tool_say(e, false);
            };
            let s = &mut self.crv_tool.as_mut().expect("running").end_bulge;
            s.uv = Some([c.u, c.v]);
            s.area = Some(Vec::new());
            s.range = None;
            self.ask_curve_tool();
            return quiet();
        };
        if let Some(mut picks) = r.end_bulge.area.clone() {
            // The start or end of the area: the edge parameter of the closest point.
            let found = narwhal_pure_core::nearest::closest_on_nurbs_surface(
                srf.order,
                srf.count,
                srf.knots.clone(),
                &srf.cvs,
                srf.rational,
                q,
                1e-9,
            );
            let Ok(c) = found else {
                let e = format!("EndBulge: no closest point on '{}'", self.label_of(id));
                return self.curve_tool_say(e, false);
            };
            let along = 1 - srf_edge(&srf, uv).0;
            picks.push([c.u, c.v][along]);
            let s = &mut self.crv_tool.as_mut().expect("running").end_bulge;
            if picks.len() == 2 {
                let (a, b) = (picks[0].min(picks[1]), picks[0].max(picks[1]));
                if !(a < uv[along] && uv[along] < b) {
                    s.area = Some(Vec::new());
                    return self.curve_tool_say(
                        "EndBulge: the area must contain the picked place; pick its start again"
                            .into(),
                        false,
                    );
                }
                s.range = Some([a, b]);
                s.area = None;
            } else {
                s.area = Some(picks);
            }
            self.ask_curve_tool();
            return quiet();
        }
        let keep = r.end_bulge.keep(srf_edge(&srf, uv).1 == 1);
        let other = r.end_bulge.preserve;
        let from = srf_point(&srf, uv[0], uv[1]).unwrap_or(q);
        let s = &mut self.crv_tool.as_mut().expect("running").end_bulge;
        s.uv = None;
        s.press = None;
        let range = s.range.take();
        match srf_end_bulged(&srf, uv, q, keep, other, range) {
            Ok(e) => {
                s.srf_work = Some(e);
                s.edits += 1;
                let said = format!("EndBulge: moved by {}", py_format_g(dist(q, from)));
                self.curve_tool_say(said, false)
            }
            Err(e) => {
                let e = format!("EndBulge: '{}' {e}", self.label_of(id));
                self.curve_tool_say(e, false)
            }
        }
    }

    /// The curve being edited (with this session's edits), for the preview.
    pub(super) fn end_bulge_base(&self) -> Option<NurbsCurve> {
        self.end_bulge_curve().map(|(_, c)| c)
    }

    /// The release of the press that picked the place: away from the press (more than
    /// 3 px, the click tolerance) it gives the new location -- dragging the point. One
    /// drag is one edit of the session, so Enter still makes ONE Undo step.
    pub(crate) fn end_bulge_release(&mut self, x: f64, y: f64) -> Option<Changed> {
        let r = self.crv_tool.as_mut()?;
        if r.kind != Kind::EndBulge {
            return None;
        }
        let [px, py] = r.end_bulge.press.take()?;
        if !r.end_bulge.picked() || (x - px).hypot(y - py) <= 3.0 {
            return Some(quiet());
        }
        // A drag edits the entire edge (OURS: no area is picked mid-drag).
        r.end_bulge.area = None;
        let Some(s) = self.snapped(x, y) else {
            return Some(quiet());
        };
        self.hud
            .cmd
            .message(format!("> {}", crate::app::world_pick_text(s.point)));
        let c = self.end_bulge_point(s.point);
        self.sync();
        Some(c)
    }

    fn end_bulge_curve(&self) -> Option<(hd::Id, NurbsCurve)> {
        let r = self.crv_tool.as_ref()?;
        let id = r.first?;
        if let Some(w) = &r.end_bulge.work {
            return Some((id, w.clone()));
        }
        match self.geometry_of(id) {
            Some(Geometry::Curve(c)) => Some((id, c)),
            _ => None,
        }
    }

    pub(super) fn end_bulge_prompt(&self) -> &'static str {
        let r = self.crv_tool.as_ref().expect("running");
        match (r.first.is_some(), r.end_bulge.picked()) {
            (false, _) => "Select curve or surface to adjust near its end:",
            (true, false) if r.end_bulge.srf => {
                "Point on surface near the edge to edit. Press Enter when done:"
            }
            (true, false) => "Point on curve to edit. Press Enter when done:",
            (true, true) if r.end_bulge.area.as_ref().is_some_and(Vec::is_empty) => {
                "Pick the start of the area on the edge to edit, or press Enter to edit entire edge:"
            }
            (true, true) if r.end_bulge.area.is_some() => "Pick the end of the area:",
            (true, true) => "New location for the point:",
        }
    }

    pub(super) fn end_bulge_begin(&mut self, ids: Vec<hd::Id>) -> Changed {
        let Some(id) = ids.first().copied() else {
            return quiet();
        };
        match self.geometry_of(id) {
            Some(Geometry::Curve(c)) if !is_closed(&c) => {}
            Some(Geometry::Curve(_)) => {
                self.scene.selected.clear();
                let e = format!(
                    "EndBulge: '{}' is closed; pick an open curve",
                    self.label_of(id)
                );
                return self.curve_tool_say(e, false);
            }
            Some(Geometry::Brep { faces, edges })
                if crate::authority::surface_object(&faces, &edges) =>
            {
                let r = self.crv_tool.as_mut().expect("running");
                r.end_bulge.srf = true;
            }
            Some(Geometry::Brep { faces, .. }) => {
                self.scene.selected.clear();
                let what = if faces.len() == 1 {
                    "is a trimmed surface; EndBulge on trimmed surfaces is not implemented yet"
                } else {
                    "is a polysurface; EndBulge on polysurfaces is not implemented yet"
                };
                let e = format!("EndBulge: '{}' {what}", self.label_of(id));
                return self.curve_tool_say(e, false);
            }
            Some(Geometry::Solid(_)) => {
                self.scene.selected.clear();
                let e = format!(
                    "EndBulge: '{}' is a solid; EndBulge on polysurfaces and solids is not \
                     implemented yet",
                    self.label_of(id)
                );
                return self.curve_tool_say(e, false);
            }
            _ => {
                self.scene.selected.clear();
                let e = format!(
                    "EndBulge: '{}' is not a curve or a surface",
                    self.label_of(id)
                );
                return self.curve_tool_say(e, false);
            }
        }
        self.crv_tool.as_mut().expect("running").first = Some(id);
        self.scene.selected.clear();
        self.ask_curve_tool();
        quiet()
    }

    /// The place on the curve (its nearest point to `q`), then where it goes.
    pub(super) fn end_bulge_point(&mut self, q: P3) -> Changed {
        if self.crv_tool.as_ref().is_some_and(|r| r.end_bulge.srf) {
            return self.end_bulge_srf_point(q);
        }
        let Some((id, c)) = self.end_bulge_curve() else {
            return self.curve_tool_end("EndBulge: the curve is gone".into(), false);
        };
        let n = nurbs(&c).expect("a valid curve");
        let r = self.crv_tool.as_ref().expect("running");
        let Some(t) = r.end_bulge.at else {
            let t = narwhal_pure_core::nearest::search(&n, q, false).t;
            self.crv_tool.as_mut().expect("running").end_bulge.at = Some(t);
            self.ask_curve_tool();
            return quiet();
        };
        let keep = r.end_bulge.keep(at_end(&c, t));
        let other = r.end_bulge.preserve;
        let from = n.point(t);
        let s = &mut self.crv_tool.as_mut().expect("running").end_bulge;
        s.at = None;
        s.press = None;
        match end_bulged(&c, t, q, keep, other) {
            Ok(e) => {
                s.work = Some(e);
                s.edits += 1;
                let said = format!("EndBulge: moved by {}", py_format_g(dist(q, from)));
                self.curve_tool_say(said, false)
            }
            Err(e) => {
                let e = format!("EndBulge: '{}' {e}", self.label_of(id));
                self.curve_tool_say(e, false)
            }
        }
    }

    /// Enter: the session's edits go into the document as ONE Undo step.
    pub(super) fn end_bulge_finish(&mut self) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        if r.end_bulge.area.as_ref().is_some_and(Vec::is_empty) {
            // Enter at the area's start: the entire edge (MEASURED).
            r.end_bulge.area = None;
            self.ask_curve_tool();
            return quiet();
        }
        if r.end_bulge.srf {
            let (Some(id), Some(work)) = (r.first, r.end_bulge.srf_work.clone()) else {
                return self.curve_tool_end("EndBulge: nothing changed".into(), false);
            };
            let edits = r.end_bulge.edits;
            self.scene.keep_after_rebuild = self.scene.selected_ids();
            if let Err(e) = self.bend_in_place(vec![(id, New::Shape(surface_geometry(work)))]) {
                return self.curve_tool_end(format!("EndBulge: {e}"), false);
            }
            let s = if edits == 1 { "" } else { "s" };
            return self.curve_tool_end(
                format!("EndBulge: the surface changed ({edits} edit{s})"),
                true,
            );
        }
        let (Some(id), Some(work)) = (r.first, r.end_bulge.work.clone()) else {
            return self.curve_tool_end("EndBulge: nothing changed".into(), false);
        };
        let edits = r.end_bulge.edits;
        self.scene.keep_after_rebuild = self.scene.selected_ids();
        if let Err(e) = self.bend_in_place(vec![(id, New::Shape(Geometry::Curve(work)))]) {
            return self.curve_tool_end(format!("EndBulge: {e}"), false);
        }
        let s = if edits == 1 { "" } else { "s" };
        self.curve_tool_end(
            format!("EndBulge: the curve changed ({edits} edit{s})"),
            true,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};

    fn said(a: &App) -> String {
        a.hud.cmd.transcript().join("\n")
    }

    fn undos(a: &App) -> usize {
        a.history
            .authority
            .as_ref()
            .map_or(0, |h| h.doc.undo_count())
    }

    fn curve(a: &App, i: usize) -> NurbsCurve {
        match &a.scene.doc.objects[i].geometry {
            Geometry::Curve(c) => c.clone(),
            g => panic!("{g:?}"),
        }
    }

    /// A planar degree-3 curve of 8 control points, uneven knots.
    fn cubic() -> NurbsCurve {
        let pts = [
            [0., 0.],
            [1., 1.],
            [3., 1.5],
            [5., 0.5],
            [7., 2.],
            [9., 1.],
            [10., 3.],
            [12., 2.],
        ];
        NurbsCurve {
            order: 4,
            knots: vec![0., 0., 0., 1., 2.5, 3., 4., 6., 6., 6.],
            cvs: pts.iter().flat_map(|p| [p[0], p[1], 0.0, 1.0]).collect(),
            rational: false,
        }
    }

    fn ends(c: &NurbsCurve, t: f64) -> [[f64; 3]; 3] {
        nurbs(c).unwrap().derivatives(t)
    }

    fn curvature(d: [[f64; 3]; 3]) -> f64 {
        let (v, a) = (d[1], d[2]);
        let cr = [
            v[1] * a[2] - v[2] * a[1],
            v[2] * a[0] - v[0] * a[2],
            v[0] * a[1] - v[1] * a[0],
        ];
        dist(cr, [0.; 3]) / dist(v, [0.; 3]).powi(3)
    }

    /// Acceptance: Tangency keeps end point and end tangent to 1e-12; the curve passes
    /// through the new location; the far end stays.
    #[test]
    fn tangency_keeps_the_end_and_hits_the_target() {
        let c = cubic();
        let (t, target) = (1.2, [2.0, 3.0, 0.5]);
        let e = end_bulged(&c, t, target, 2, 1).unwrap();
        let (d0, d1) = (ends(&c, 0.0), ends(&e, 0.0));
        assert!(dist(d0[0], d1[0]) < 1e-12 && dist(d0[1], d1[1]) < 1e-12);
        assert!(dist(nurbs(&e).unwrap().point(t), target) < 1e-12);
        assert_eq!((e.order, &e.knots), (c.order, &c.knots));
        assert_eq!(&e.cvs[28..32], &c.cvs[28..32], "the far end stays");
        // only the first free control point moved
        let moved: Vec<usize> = (0..8)
            .filter(|i| e.cvs[4 * i..4 * i + 4] != c.cvs[4 * i..4 * i + 4])
            .collect();
        assert_eq!(moved, vec![2]);
    }

    /// B38.27 (MEASURED endbulge.htm PreserveOtherEnd "Maintains the specified continuity
    /// at the other end"): on one cubic Bezier span, Curvature at both ends raises the degree
    /// exactly until the moved point is free of both; None lets the other end move.
    #[test]
    fn preserve_other_end_keeps_the_far_end_curvature() {
        let c = NurbsCurve {
            order: 4,
            knots: vec![0., 0., 0., 1., 1., 1.],
            cvs: [[0., 0., 0.], [1., 2., 0.], [3., 2., 0.], [4., 0., 0.]]
                .iter()
                .flat_map(|p| [p[0], p[1], p[2], 1.0])
                .collect(),
            rational: false,
        };
        let (t, target) = (0.2, [0.9, 1.4, 0.3]);
        let e = end_bulged(&c, t, target, 3, 3).unwrap();
        assert_eq!(e.cvs.len() / 4, 7, "degree raised so seven points");
        assert!(dist(nurbs(&e).unwrap().point(t), target) < 1e-12);
        let (d0, d1) = (ends(&c, 1.0), ends(&e, 1.0));
        assert!(dist(d0[0], d1[0]) < 1e-12 && dist(d0[1], d1[1]) < 1e-9);
        assert!((curvature(d0) - curvature(d1)).abs() < 1e-9);
        let (s0, s1) = (ends(&c, 0.0), ends(&e, 0.0));
        assert!(
            (curvature(s0) - curvature(s1)).abs() < 1e-9,
            "the edited end too"
        );
        // None: no raise, and the far end itself is the point that moves.
        let n = end_bulged(&c, t, target, 3, 0).unwrap();
        assert_eq!(n.cvs.len() / 4, 4);
        assert!(dist(ends(&n, 1.0)[0], d0[0]) > 1e-6);
    }

    /// Acceptance: Curvature keeps end curvature within 1e-9 (here at the far end:
    /// the place picked nearer the end at parameter 6).
    #[test]
    fn curvature_keeps_the_end_curvature() {
        let c = cubic();
        let (t, target) = (5.0, [10.0, 0.0, 0.0]);
        let e = end_bulged(&c, t, target, 3, 1).unwrap();
        let (d0, d1) = (ends(&c, 6.0), ends(&e, 6.0));
        assert!(dist(d0[0], d1[0]) < 1e-12 && dist(d0[1], d1[1]) < 1e-12);
        assert!((curvature(d0) - curvature(d1)).abs() < 1e-9);
        assert!(dist(nurbs(&e).unwrap().point(t), target) < 1e-12);
        assert_eq!(&e.cvs[0..4], &c.cvs[0..4], "the other end stays");
        // Position alone lets the tangent change
        let p = end_bulged(&c, t, target, 1, 1).unwrap();
        assert!(dist(ends(&p, 6.0)[1], d0[1]) > 1e-3);
        assert!(dist(ends(&p, 6.0)[0], d0[0]) < 1e-12);
    }

    /// A line has too few points: it is raised in degree exactly first.
    #[test]
    fn a_line_is_raised_in_degree_exactly() {
        let line = NurbsCurve {
            order: 2,
            knots: vec![0., 4.],
            cvs: vec![0., 0., 0., 1., 4., 0., 0., 1.],
            rational: false,
        };
        let up = elevated(&elevated(&line).unwrap()).unwrap();
        assert_eq!((up.order, up.cvs.len()), (4, 16));
        for i in 0..=8 {
            let u = f64::from(i) / 2.0;
            assert!(dist(nurbs(&up).unwrap().point(u), [u, 0., 0.]) < 1e-14);
        }
        let e = end_bulged(&line, 1.0, [1.0, 1.0, 0.0], 2, 1).unwrap();
        assert_eq!(e.order, 4);
        assert!(dist(nurbs(&e).unwrap().point(1.0), [1.0, 1.0, 0.0]) < 1e-12);
        assert!(dist(ends(&e, 0.0)[1], ends(&up, 0.0)[1]) < 1e-12);
        assert!(dist(nurbs(&e).unwrap().point(4.0), [4.0, 0.0, 0.0]) < 1e-12);
    }

    fn app_with_curve() -> (App, String, NurbsCurve, usize) {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        typed(
            &mut a,
            "Curve\n0,0,0\n2,1,0\n4,0,0\n6,1,0\n8,0,0\n10,1,0\n\n",
        );
        let name = a.scene.doc.objects[0].id_string();
        let (c, n) = (curve(&a, 0), undos(&a));
        (a, name, c, n)
    }

    /// In the app: two edits, Enter, ONE Undo step that restores the curve.
    #[test]
    fn end_bulge_in_the_app_is_one_undo() {
        let (mut a, name, before, n) = app_with_curve();
        typed(
            &mut a,
            &format!("EndBulge\n{name}\nContinuity=Tangency\n2,1,0\n2,3,0\n1,1,0\n1,2,0\n\n"),
        );
        assert!(
            said(&a).contains("EndBulge: the curve changed (2 edits)"),
            "{}",
            said(&a)
        );
        let after = curve(&a, 0);
        assert_ne!(after, before);
        let (d0, d1) = (ends(&before, 0.0), ends(&after, 0.0));
        assert!(dist(d0[0], d1[0]) < 1e-12 && dist(d0[1], d1[1]) < 1e-12);
        assert_eq!(undos(&a), n + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(curve(&a, 0), before);
    }

    /// Each end has its own continuity: Continuity1=Position at the start moves the
    /// second control point, Continuity2=Tangency at the end moves the third from last.
    #[test]
    fn each_end_has_its_own_continuity() {
        let (mut a, name, before, _) = app_with_curve();
        typed(&mut a, &format!("EndBulge\n{name}\n"));
        let opts = a.prompt();
        assert!(
            opts.contains("Continuity1=Curvature") && opts.contains("Continuity2=Curvature"),
            "{opts}"
        );
        typed(&mut a, "Continuity1=Position\nContinuity2=Tangency\n");
        let opts = a.prompt();
        assert!(
            opts.contains("Continuity1=Position") && opts.contains("Continuity2=Tangency"),
            "{opts}"
        );
        typed(&mut a, "1,0.5,0\n1,2,0\n9,0.5,0\n9,2,0\n\n");
        assert!(
            said(&a).contains("the curve changed (2 edits)"),
            "{}",
            said(&a)
        );
        let after = curve(&a, 0);
        let n = before.cvs.len() / 4;
        assert_eq!(after.cvs.len(), before.cvs.len());
        let moved: Vec<usize> = (0..n)
            .filter(|i| after.cvs[4 * i..4 * i + 4] != before.cvs[4 * i..4 * i + 4])
            .collect();
        assert_eq!(moved, vec![1, n - 3], "{}", said(&a));
    }

    /// Esc after an edit leaves the curve unchanged and makes no Undo step.
    #[test]
    fn escape_leaves_the_curve_unchanged() {
        let (mut a, name, before, n) = app_with_curve();
        typed(&mut a, &format!("EndBulge\n{name}\n2,1,0\n2,3,0\n"));
        assert!(a.crv_tool.is_some());
        a.key(crate::app::Key::Esc, 0, "");
        assert_eq!(curve(&a, 0), before);
        assert_eq!(undos(&a), n);
    }

    /// Dragging the point: the press picks the place, the preview follows the cursor
    /// (passing exactly through it), the release is the edit, and Enter is ONE Undo step.
    #[test]
    fn dragging_the_point_previews_then_edits_with_one_undo() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = crate::app::tests::four_views();
        a.scene.active = 0; // Top
        typed(
            &mut a,
            "Curve\n0,0,0\n2,1,0\n4,0,0\n6,1,0\n8,0,0\n10,1,0\n\n",
        );
        let name = a.scene.doc.objects[0].id_string();
        let (before, n) = (curve(&a, 0), undos(&a));
        typed(&mut a, &format!("EndBulge\n{name}\n"));
        let on = nurbs(&before)
            .unwrap()
            .point(0.2 * nurbs(&before).unwrap().domain().1);
        let cam = a.scene.views[0].camera;
        let (x0, y0) = crate::snap::project(&cam, on).unwrap();
        a.cursor(x0, y0);
        a.press_with(x0, y0, false, false);
        let r = a.crv_tool.as_ref().unwrap();
        assert!(
            r.end_bulge.picked() && r.end_bulge.press.is_some(),
            "{}",
            said(&a)
        );
        let target = [2.0, 4.0, 0.0];
        let (x1, y1) = crate::snap::project(&cam, target).unwrap();
        a.cursor(x1, y1);
        // live preview through the cursor, the document untouched
        let w = a.curve_tool_wires(Some(target));
        assert_eq!(w.len(), 1);
        let near = w[0]
            .iter()
            .map(|p| dist(*p, target))
            .fold(f64::INFINITY, f64::min);
        assert!(near < 0.1, "preview misses the cursor by {near}");
        assert_eq!(curve(&a, 0), before);
        a.release(x1, y1);
        assert!(said(&a).contains("EndBulge: moved by"), "{}", said(&a));
        assert_eq!(undos(&a), n, "no Undo step before Enter");
        typed(&mut a, "\n");
        assert!(
            said(&a).contains("EndBulge: the curve changed (1 edit)"),
            "{}",
            said(&a)
        );
        let after = curve(&a, 0);
        assert_ne!(after, before);
        assert!(dist(ends(&after, 0.0)[1], ends(&before, 0.0)[1]) < 1e-12);
        assert_eq!(undos(&a), n + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(curve(&a, 0), before);
    }

    /// A wavy rational bicubic surface: u along x (0..10, 6 rows), v along y (0..8, 5).
    fn wavy() -> NurbsSurface {
        let mut cvs = Vec::new();
        for i in 0..6 {
            for j in 0..5 {
                let (x, y) = (2.0 * i as f64, 2.0 * j as f64);
                let z = ((i * 7 + j * 3) % 5) as f64 * 0.4;
                let w = 1.0 + 0.1 * ((i + 2 * j) % 3) as f64;
                cvs.extend([x * w, y * w, z * w, w]);
            }
        }
        NurbsSurface {
            order: [4, 4],
            count: [6, 5],
            knots: [
                vec![0., 0., 0., 1., 2.5, 3., 3., 3.],
                vec![0., 0., 0., 1., 2., 2., 2.],
            ],
            cvs,
            rational: true,
        }
    }

    /// The largest distance between `a` and `b` along the u-start edge's offset `h`.
    fn apart(a: &NurbsSurface, b: &NurbsSurface, h: f64) -> f64 {
        (0..=20)
            .map(|k| {
                let v = 2.0 * f64::from(k) / 20.0;
                dist(srf_point(a, h, v).unwrap(), srf_point(b, h, v).unwrap())
            })
            .fold(0.0, f64::max)
    }

    /// MEASURED contact at the edited edge: Position/Tangency/Curvature give a change of
    /// order 1/2/3 in the distance from the edge (G0/G1/G2 kept), the picked place lands
    /// exactly on the target, and knots, weights and the far rows are untouched.
    #[test]
    fn surface_end_bulge_keeps_g0_g1_g2_at_the_edge() {
        let s = wavy();
        let uv = [0.4, 1.1];
        let target = [1.0, 2.0, 5.0];
        for keep in 1..=3 {
            let e = srf_end_bulged(&s, uv, target, keep, 1, None).unwrap();
            assert!(dist(srf_point(&e, uv[0], uv[1]).unwrap(), target) < 1e-9);
            assert_eq!((&e.knots, e.order, e.count), (&s.knots, s.order, s.count));
            for k in 0..30 {
                assert_eq!(e.cvs[4 * k + 3], s.cvs[4 * k + 3], "weight {k}");
            }
            assert_eq!(e.cvs[4 * 5 * (keep + 1)..], s.cvs[4 * 5 * (keep + 1)..]);
            assert!(apart(&e, &s, 0.0) < 1e-12, "G0 at the edge");
            let (d1, d2) = (apart(&e, &s, 1e-2), apart(&e, &s, 1e-3));
            let order = (d1 / d2).log10();
            assert!(
                (order - keep as f64).abs() < 0.2,
                "keep {keep}: contact order {order}"
            );
        }
        // The v-end edge: rows across v.
        let e = srf_end_bulged(&s, [1.5, 1.9], target, 2, 1, None).unwrap();
        assert!(dist(srf_point(&e, 1.5, 1.9).unwrap(), target) < 1e-9);
        for i in 0..6 {
            for j in 3..5 {
                let k = 4 * (i * 5 + j);
                assert_eq!(e.cvs[k..k + 4], s.cvs[k..k + 4]);
            }
        }
        // Too few rows across the edge is refused by name.
        let e = srf_end_bulged(&s, [1.5, 1.9], target, 4, 1, None).unwrap_err();
        assert!(e.contains("too few"), "{e}");
        // B38.27: 5 rows across v; Tangency here and Curvature kept at the other edge
        // need 3 + 3, too many; with PreserveOtherEnd=Tangency (2) it fits.
        assert!(srf_end_bulged(&s, [1.5, 1.9], target, 2, 3, None).is_err());
        assert!(srf_end_bulged(&s, [1.5, 1.9], target, 2, 2, None).is_ok());
    }

    fn app_with_surface(g: Geometry) -> (App, String) {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = crate::app::tests::four_views();
        a.ensure_authority().unwrap();
        a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
        a.scene.selected.clear();
        let name = a.scene.doc.objects[0].id_string();
        (a, name)
    }

    fn srf(a: &App) -> NurbsSurface {
        match &a.scene.doc.objects[0].geometry {
            Geometry::Brep { faces, .. } => faces[0].surface.clone(),
            g => panic!("not a surface: {g:?}"),
        }
    }

    /// In the app: the surface-first prompt, a typed place near the edge, a preview
    /// through the cursor, two edits, Enter as ONE Undo step that Undo restores.
    #[test]
    fn surface_end_bulge_in_the_app_is_one_undo() {
        let (mut a, name) = app_with_surface(surface_geometry(wavy()));
        let (before, n) = (srf(&a), undos(&a));
        typed(&mut a, "EndBulge\n");
        let p = a.curve_tool_prompt().unwrap();
        assert!(p.starts_with("Select curve or surface"), "{p}");
        // The real options (MEASURED, help EndBulge: "the continuity for each end").
        typed(
            &mut a,
            &format!("{name}\nContinuity1=Curvature\nContinuity2=Curvature\n"),
        );
        let t = a.hud.cmd.transcript().join("\n");
        assert!(!t.contains("Unknown answer"), "{t}");
        let p = a.curve_tool_prompt().unwrap();
        assert!(p.starts_with("Point on surface near the edge"), "{p}");
        let on = srf_point(&before, 0.4, 1.1).unwrap();
        typed(&mut a, &format!("{},{},{}\n", on[0], on[1], on[2]));
        let p = a.curve_tool_prompt().unwrap();
        assert!(p.starts_with("Pick the start of the area"), "{p}");
        typed(&mut a, "\n");
        let target = [1.0, 2.0, 5.0];
        let w = a.curve_tool_wires(Some(target));
        let near = w
            .iter()
            .flatten()
            .map(|p| dist(*p, target))
            .fold(f64::INFINITY, f64::min);
        assert!(!w.is_empty() && near < 0.1, "preview misses by {near}");
        assert_eq!(srf(&a), before, "the preview leaves the document");
        typed(&mut a, "1,2,5\n");
        assert!(said(&a).contains("EndBulge: moved by"), "{}", said(&a));
        let on = srf_point(&before, 0.6, 1.0).unwrap();
        typed(
            &mut a,
            &format!("{},{},{}\n\n2,2,3\n\n", on[0], on[1], on[2]),
        );
        assert!(
            said(&a).contains("EndBulge: the surface changed (2 edits)"),
            "{}",
            said(&a)
        );
        let after = srf(&a);
        assert_ne!(after, before);
        // Curvature: the three rows at the edited edge stay, the far two too.
        assert_eq!(after.cvs[..4 * 15], before.cvs[..4 * 15]);
        assert_eq!(after.cvs[4 * 20..], before.cvs[4 * 20..]);
        assert_eq!(after.knots, before.knots);
        assert_eq!(undos(&a), n + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(srf(&a), before);
    }

    /// Clicking the surface picks the exact ray hit; the drag's release is the edit.
    #[test]
    fn surface_end_bulge_drag() {
        let (mut a, name) = app_with_surface(surface_geometry(wavy()));
        a.scene.active = 0; // Top
        let (before, n) = (srf(&a), undos(&a));
        typed(
            &mut a,
            &format!("EndBulge\n{name}\nContinuity1=Position\nContinuity2=Position\n"),
        );
        let t = a.hud.cmd.transcript().join("\n");
        assert!(
            !t.contains("Unknown answer") && !t.contains("No object named"),
            "{t}"
        );
        let on = srf_point(&before, 0.3, 1.0).unwrap();
        let cam = a.scene.views[0].camera;
        let (x0, y0) = crate::snap::project(&cam, on).unwrap();
        a.cursor(x0, y0);
        a.press_with(x0, y0, false, false);
        let r = a.crv_tool.as_ref().unwrap();
        assert!(r.end_bulge.picked(), "{}", said(&a));
        let uv = r.end_bulge.uv.unwrap();
        assert!(
            (uv[0] - 0.3).abs() < 1e-6 && (uv[1] - 1.0).abs() < 1e-6,
            "{uv:?}"
        );
        let (x1, y1) = crate::snap::project(&cam, [0.0, 6.0, 0.0]).unwrap();
        a.cursor(x1, y1);
        a.release(x1, y1);
        assert!(said(&a).contains("EndBulge: moved by"), "{}", said(&a));
        typed(&mut a, "\n");
        assert_eq!(undos(&a), n + 1);
        assert_eq!(srf(&a).cvs[..4 * 5], before.cvs[..4 * 5]);
        // Position keeps only the edge row: the next row moves (Curvature would keep it).
        assert_ne!(srf(&a).cvs[4 * 5..4 * 10], before.cvs[4 * 5..4 * 10]);
        assert_ne!(srf(&a), before);
    }

    /// B38.27 (MEASURED endbulge.htm: the area's effect "will taper off to zero at each
    /// end of the region"): with an area the edge outside it stays exactly, the change
    /// tapers, the picked place still lands exactly on the target; without one every
    /// point of the row moves alike.
    #[test]
    fn surface_end_bulge_area_tapers_to_zero() {
        let s = wavy(); // u-start edge: rows across u, the edge runs along v (0..2)
        let (uv, target) = ([0.3, 1.0], [0.5, 4.0, 4.0]);
        let whole = srf_end_bulged(&s, uv, target, 1, 1, None).unwrap();
        let part = srf_end_bulged(&s, uv, target, 1, 1, Some([0.5, 1.6])).unwrap();
        for e in [&whole, &part] {
            assert!(dist(srf_point(e, uv[0], uv[1]).unwrap(), target) < 1e-9);
        }
        let moved = |e: &NurbsSurface, j: usize| {
            let k = 4 * (5 + j); // row 1 (first free), CV j along v
            dist(
                e.cvs[k..k + 3].try_into().unwrap(),
                s.cvs[k..k + 3].try_into().unwrap(),
            )
        };
        let w: Vec<f64> = (0..5).map(|j| moved(&whole, j)).collect();
        let p: Vec<f64> = (0..5).map(|j| moved(&part, j)).collect();
        assert!(w.iter().all(|&d| d > 1e-3), "{w:?}");
        // Greville v: 0, 1/3, 1, 5/3, 2 -- only 1 inside (0.5, 1.6), so only CV 2 moves.
        assert_eq!(
            srf_taper(&s, 1, 1.0, Some([0.5, 1.6])),
            vec![0., 0., 1., 0., 0.]
        );
        assert!(
            p[2] > 1e-3 && [0, 1, 3, 4].iter().all(|&j| p[j] == 0.0),
            "{p:?}"
        );
        // Outside the area the surface is exactly unchanged.
        for k in 0..=10 {
            let u = 0.3 * f64::from(k);
            assert_eq!(srf_point(&part, u, 0.0), srf_point(&s, u, 0.0));
            assert_eq!(srf_point(&part, u, 2.0), srf_point(&s, u, 2.0));
        }
        // A wide area tapers: the hat is 1 at the place, less towards the area's ends.
        let t = srf_taper(&s, 1, 1.0, Some([-0.5, 2.5]));
        assert!(
            t[2] == 1.0 && t[1] < 1.0 && t[0] < t[1] && t[0] > 0.0,
            "{t:?}"
        );
    }

    /// In the app: the place, the area's start and end, then the new location.
    #[test]
    fn surface_end_bulge_area_in_the_app() {
        let (mut a, name) = app_with_surface(surface_geometry(wavy()));
        let before = srf(&a);
        typed(&mut a, &format!("EndBulge\n{name}\nContinuity1=Position\n"));
        let at = |u: f64, v: f64| {
            let p = srf_point(&before, u, v).unwrap();
            format!("{},{},{}\n", p[0], p[1], p[2])
        };
        typed(&mut a, &(at(0.3, 1.0) + &at(0.0, 0.5)));
        let p = a.curve_tool_prompt().unwrap();
        assert!(p.starts_with("Pick the end of the area"), "{p}");
        typed(&mut a, &(at(0.0, 1.6) + "0.5,4,4\n\n"));
        assert!(
            said(&a).contains("the surface changed (1 edit)"),
            "{}",
            said(&a)
        );
        let after = srf(&a);
        let changed: Vec<usize> = (0..30)
            .filter(|k| after.cvs[4 * k..4 * k + 4] != before.cvs[4 * k..4 * k + 4])
            .collect();
        assert_eq!(
            changed,
            vec![7],
            "only row 1's middle control point: {}",
            said(&a)
        );
    }

    /// A bare `Continuity` is not an EndBulge option: the answer is reported as unknown and
    /// neither end changes (OURS: the curve tools' `Unknown answer`).
    #[test]
    fn a_bare_continuity_is_an_unknown_answer() {
        let (mut a, name) = app_with_surface(surface_geometry(wavy()));
        typed(&mut a, &format!("EndBulge\n{name}\nContinuity1=Tangency\n"));
        typed(&mut a, "Continuity=Position\n");
        assert!(
            said(&a).contains("Unknown answer \"Continuity=Position\""),
            "{}",
            said(&a)
        );
        let opts = a.crv_tool.as_ref().unwrap().end_bulge.options().join(" ");
        assert_eq!(
            opts,
            "Continuity1=Tangency Continuity2=Curvature PreserveOtherEnd=Position"
        );
    }

    /// Polysurfaces, trimmed surfaces and too-small surfaces are refused by name.
    #[test]
    fn surface_end_bulge_refusals() {
        let mut a = app();
        typed(&mut a, "Box\n0,0,0\n4,4,0\n3\n");
        let name = a.scene.doc.objects[0].id_string();
        typed(&mut a, &format!("EndBulge\n{name}\n"));
        let t = said(&a);
        assert!(
            t.contains("not implemented yet") && !t.contains("not a curve"),
            "{t}"
        );
        let plane = NurbsSurface {
            order: [2, 2],
            count: [2, 2],
            knots: [vec![0., 1.], vec![0., 1.]],
            cvs: vec![
                0., 0., 0., 1., 0., 3., 0., 1., 4., 0., 0., 1., 4., 3., 0., 1.,
            ],
            rational: false,
        };
        let (mut a, name) = app_with_surface(surface_geometry(plane));
        let n = undos(&a);
        typed(&mut a, &format!("EndBulge\n{name}\n0.1,1,0\n\n0.1,1,2\n"));
        let t = said(&a);
        assert!(t.contains("too few to keep it like this"), "{t}");
        typed(&mut a, "\n");
        assert_eq!(undos(&a), n);
    }
}
