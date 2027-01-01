// SPDX-License-Identifier: GPL-3.0-or-later
//! BlendSrf (#1413) and MatchSrf (#1414): exact NURBS surface continuity at an edge,
//! built by `effects_surfaces::surface_built` (so a live session runs them on the exact
//! worker and publishes ONE Undo record).
//!
//! Both read each picked surface as ONE untrimmed, non-rational tensor-product B-spline
//! (`brep_data` faces, straight lofts, four-sided planar faces and straight-edged edge
//! surfaces -- all exact), turn it so the picked edge is the first control row (the
//! index map is exact; reversed knots are negated, never re-derived), and work on the
//! control rows only:
//!
//! * The cross-boundary derivatives of a B-spline at a clamped edge are exact B-splines
//!   with the SAME along-edge basis: `S_v = a (P1 - P0)` and
//!   `S_vv = b ((P2 - P1)/h2 - (P1 - P0)/h1)` per column (DERIVED from the derivative
//!   curve of a clamped B-spline).
//! * The two along-edge bases are made identical by exact knot insertion (Boehm) after
//!   the second edge's domain is mapped onto the first; OURS V1: different along-edge
//!   degrees and rational surfaces are refused by name (degree elevation is not
//!   implemented yet).
//! * BlendSrf: per column, the Bezier of degree `k0 + k1 + 1` (Position 1, Tangency 3,
//!   Curvature 5; DERIVED) whose end derivatives are the reparametrised edge
//!   derivatives `-s0 S0_v, s0^2 S0_vv` and `s1 S1_v, s1^2 S1_vv` -- so the blend is a
//!   linear reparametrisation of each surface to that order: G1/G2 exactly, not
//!   approximately. OURS: `s = bulge * gap / mean |S_v|`.
//! * MatchSrf: the first row becomes the target's edge row; Tangency solves the second
//!   row so `S_v = -c T_v` (OURS: `c` keeps the surface's mean second-row spacing);
//!   Curvature the third so `S_vv = c^2 T_vv`. No other control point moves; when the
//!   bases already agree every other row is bit-identical. The target never changes.
//!
//! The results travel as `brep_data` recipes (one face, four boundary edges) that OCCT
//! rebuilds exactly; nothing is sampled, meshed or approximated.
use crate::document::{Document, Geometry, NurbsCurve};
use narwhal_command_core::engine::CommandId;
use narwhal_command_core::surface_cmds::SurfaceRequest;
use serde_json::{json, Value};

type P3 = [f64; 3];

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
fn norm(a: P3) -> f64 {
    dot(a, a).sqrt()
}

/// A non-rational tensor-product B-spline: `p[i * n[1] + j]`, `i` along u, full clamped
/// knot vectors (`n + deg + 1` values each).
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Srf {
    pub deg: [usize; 2],
    pub n: [usize; 2],
    pub knots: [Vec<f64>; 2],
    pub p: Vec<P3>,
}

impl Srf {
    /// The same surface as an untrimmed face.
    pub(super) fn untrimmed(&self) -> crate::document::Face {
        let own = |t: &[f64]| t[1..t.len() - 1].to_vec();
        crate::document::Face {
            surface: crate::document::NurbsSurface {
                order: self.deg.map(|d| d + 1),
                count: self.n,
                knots: [own(&self.knots[0]), own(&self.knots[1])],
                cvs: self
                    .p
                    .iter()
                    .flat_map(|p| [p[0], p[1], p[2], 1.0])
                    .collect(),
                rational: false,
            },
            planar: false,
            outer_loop: Vec::new(),
            inner_loops: Vec::new(),
            uv_loops: Vec::new(),
        }
    }
    fn at(&self, i: usize, j: usize) -> P3 {
        self.p[i * self.n[1] + j]
    }

    /// The size scale of the control net (for tolerances).
    fn size(&self) -> f64 {
        let o = self.p[0];
        self.p.iter().map(|q| norm(sub(*q, o))).fold(1.0, f64::max)
    }

    /// The point, first and second partials at `(u, v)`: `[S, Su, Sv, Suu, Suv, Svv]`.
    #[cfg(test)]
    pub fn ders(&self, u: f64, v: f64) -> [P3; 6] {
        let col = |i: usize| -> Vec<P3> { (0..self.n[1]).map(|j| self.at(i, j)).collect() };
        let mut out = [[0.0; 3]; 6];
        // Along v first for every column, then along u.
        let mut rows: [Vec<P3>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        for i in 0..self.n[0] {
            let c = col(i);
            for (k, r) in rows.iter_mut().enumerate() {
                r.push(curve_der(self.deg[1], &self.knots[1], &c, v, k));
            }
        }
        let pick = |r: &[P3], k: usize| curve_der(self.deg[0], &self.knots[0], r, u, k);
        out[0] = pick(&rows[0], 0);
        out[1] = pick(&rows[0], 1);
        out[2] = pick(&rows[1], 0);
        out[3] = pick(&rows[0], 2);
        out[4] = pick(&rows[1], 1);
        out[5] = pick(&rows[2], 0);
        out
    }

    pub fn domain(&self, d: usize) -> (f64, f64) {
        let k = &self.knots[d];
        (k[self.deg[d]], k[k.len() - 1 - self.deg[d]])
    }
}

/// de Boor evaluation of a B-spline curve (full clamped knots).
fn curve_eval(p: usize, t: &[f64], c: &[P3], x: f64) -> P3 {
    let n = c.len();
    let mut k = p;
    while k + 1 < n && x >= t[k + 1] {
        k += 1;
    }
    let mut d: Vec<P3> = (0..=p).map(|j| c[j + k - p]).collect();
    for r in 1..=p {
        for j in (r..=p).rev() {
            let i = j + k - p;
            let den = t[i + p + 1 - r] - t[i];
            let a = if den == 0.0 { 0.0 } else { (x - t[i]) / den };
            d[j] = add(mul(d[j - 1], 1.0 - a), mul(d[j], a));
        }
    }
    d[p]
}

/// The `k`-th derivative of a B-spline curve at `x` (0 for `k > p`).
#[cfg(test)]
fn curve_der(p: usize, t: &[f64], c: &[P3], x: f64, k: usize) -> P3 {
    if k == 0 {
        return curve_eval(p, t, c, x);
    }
    if p == 0 {
        return [0.0; 3];
    }
    let q: Vec<P3> = (0..c.len() - 1)
        .map(|i| {
            let den = t[i + p + 1] - t[i + 1];
            if den == 0.0 {
                [0.0; 3]
            } else {
                mul(sub(c[i + 1], c[i]), p as f64 / den)
            }
        })
        .collect();
    curve_der(p - 1, &t[1..t.len() - 1], &q, x, k - 1)
}

/// Boehm insertion of `x` once into every line along direction `d`.
fn insert_knot(s: &Srf, d: usize, x: f64) -> Srf {
    let p = s.deg[d];
    let t = &s.knots[d];
    let n = s.n[d];
    let mut k = p;
    while k + 1 < n && x >= t[k + 1] {
        k += 1;
    }
    let line = |l: usize| -> Vec<P3> {
        (0..n)
            .map(|i| if d == 0 { s.at(i, l) } else { s.at(l, i) })
            .collect()
    };
    let other = s.n[1 - d];
    let mut lines: Vec<Vec<P3>> = Vec::with_capacity(other);
    for l in 0..other {
        let c = line(l);
        let mut q = Vec::with_capacity(n + 1);
        for i in 0..=n {
            q.push(if i + p <= k {
                c[i]
            } else if i > k {
                c[i - 1]
            } else {
                let a = (x - t[i]) / (t[i + p] - t[i]);
                add(mul(c[i], a), mul(c[i - 1], 1.0 - a))
            });
        }
        lines.push(q);
    }
    let mut knots = s.knots.clone();
    knots[d].insert(k + 1, x);
    let mut nn = s.n;
    nn[d] = n + 1;
    let mut p_out = vec![[0.0; 3]; nn[0] * nn[1]];
    for (l, q) in lines.iter().enumerate() {
        for (i, v) in q.iter().enumerate() {
            let (a, b) = if d == 0 { (i, l) } else { (l, i) };
            p_out[a * nn[1] + b] = *v;
        }
    }
    Srf {
        deg: s.deg,
        n: nn,
        knots,
        p: p_out,
    }
}

/// Which boundary an edge is: the along-edge parameter direction and whether it lies at
/// the far end of the across direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Side {
    pub along: usize,
    pub far: bool,
}

/// The four boundaries: v = min, u = max, v = max, u = min.
const SIDES: [Side; 4] = [
    Side {
        along: 0,
        far: false,
    },
    Side {
        along: 1,
        far: true,
    },
    Side {
        along: 0,
        far: true,
    },
    Side {
        along: 1,
        far: false,
    },
];

/// The surface seen from an edge: `p[i][j]`, `i` along the edge, `j` across from it
/// (row 0 is the edge), with `index[i][j]` the original pole index.
#[derive(Clone, Debug)]
struct Grid {
    deg: [usize; 2],
    knots: [Vec<f64>; 2],
    p: Vec<Vec<P3>>,
    index: Vec<Vec<usize>>,
}

/// Knots of the reversed parameter: negated and reversed (exact in floating point).
fn reversed(t: &[f64]) -> Vec<f64> {
    t.iter().rev().map(|x| -x).collect()
}

fn grid(s: &Srf, side: Side) -> Grid {
    let a = side.along;
    let c = 1 - a;
    let (na, nc) = (s.n[a], s.n[c]);
    let mut p = Vec::with_capacity(na);
    let mut index = Vec::with_capacity(na);
    for i in 0..na {
        let mut row = Vec::with_capacity(nc);
        let mut idx = Vec::with_capacity(nc);
        for j in 0..nc {
            let jj = if side.far { nc - 1 - j } else { j };
            let k = if a == 0 {
                i * s.n[1] + jj
            } else {
                jj * s.n[1] + i
            };
            row.push(s.p[k]);
            idx.push(k);
        }
        p.push(row);
        index.push(idx);
    }
    let across = if side.far {
        reversed(&s.knots[c])
    } else {
        s.knots[c].clone()
    };
    Grid {
        deg: [s.deg[a], s.deg[c]],
        knots: [s.knots[a].clone(), across],
        p,
        index,
    }
}

impl Grid {
    fn reverse_along(&mut self) {
        self.p.reverse();
        self.index.reverse();
        self.knots[0] = reversed(&self.knots[0]);
    }
    fn ends(&self) -> (P3, P3) {
        (self.p[0][0], self.p[self.p.len() - 1][0])
    }
    /// The along-edge degree/knots and the poles as a surface (along = u).
    fn as_srf(&self) -> Srf {
        Srf {
            deg: self.deg,
            n: [self.p.len(), self.p[0].len()],
            knots: self.knots.clone(),
            p: self.p.iter().flatten().copied().collect(),
        }
    }
    fn from_srf(s: &Srf) -> Grid {
        let mut g = grid(s, SIDES[0]);
        g.index.iter_mut().flatten().for_each(|k| *k = usize::MAX);
        g
    }
    /// Per column: `[S_v, S_vv]` at the edge, as poles on the along-edge basis.
    fn cross_derivatives(&self) -> Vec<[P3; 2]> {
        let p = self.deg[1];
        let t = &self.knots[1];
        let a = p as f64 / (t[p + 1] - t[1]);
        self.p
            .iter()
            .map(|r| {
                let d1 = mul(sub(r[1], r[0]), a);
                let d2 = if p >= 2 {
                    let b = (p * (p - 1)) as f64 / (t[p + 1] - t[2]);
                    let h1 = t[p + 1] - t[1];
                    let h2 = t[p + 2] - t[2];
                    mul(
                        sub(
                            mul(sub(r[2], r[1]), 1.0 / h2),
                            mul(sub(r[1], r[0]), 1.0 / h1),
                        ),
                        b,
                    )
                } else {
                    [0.0; 3]
                };
                [d1, d2]
            })
            .collect()
    }
}

/// Continuity order of a continuity word.
fn order(word: &str, what: &str) -> Result<usize, String> {
    match word {
        "Position" => Ok(0),
        "Tangency" => Ok(1),
        "Curvature" => Ok(2),
        "None" => Ok(usize::MAX),
        other => Err(format!("{what}: {other} continuity is not implemented yet")),
    }
}

/// The along-edge knots of `b` mapped affinely onto `a`'s domain (ends exact).
fn map_domain(t: &[f64], p: usize, onto: (f64, f64)) -> Vec<f64> {
    let (b0, b1) = (t[p], t[t.len() - 1 - p]);
    t.iter()
        .map(|x| {
            if *x <= b0 {
                onto.0
            } else if *x >= b1 {
                onto.1
            } else {
                onto.0 + (x - b0) * (onto.1 - onto.0) / (b1 - b0)
            }
        })
        .collect()
}

/// The interior knots of `have` missing from `want` (with multiplicity).
fn missing(want: &[f64], have: &[f64], p: usize, tol: f64) -> Vec<f64> {
    let inner = |t: &[f64]| t[p + 1..t.len() - p - 1].to_vec();
    let mut pool = inner(have);
    let mut out = Vec::new();
    for x in inner(want) {
        if let Some(k) = pool.iter().position(|y| (y - x).abs() <= tol) {
            pool.remove(k);
        } else {
            out.push(x);
        }
    }
    out
}

/// Makes the along-edge bases of `a` (a surface, direction `along`) and the grid `b`
/// identical by exact knot insertion; `b`'s knot values are then `a`'s. Returns `a`
/// refined and how many knots it took.
fn merge_along(a: &Srf, along: usize, b: &mut Grid, what: &str) -> Result<(Srf, usize), String> {
    let p = a.deg[along];
    if b.deg[0] != p {
        return Err(format!(
            "{what}: the edges have different degrees along them ({p} and {}); degree \
             elevation is not implemented yet. Nothing was changed.",
            b.deg[0]
        ));
    }
    let dom = a.domain(along);
    let tol = 1e-10 * (dom.1 - dom.0).abs().max(1e-300);
    b.knots[0] = map_domain(&b.knots[0], p, dom);
    let mut a2 = a.clone();
    let add_a = missing(&b.knots[0], &a.knots[along], p, tol);
    for x in &add_a {
        a2 = insert_knot(&a2, along, *x);
    }
    let mut bs = b.as_srf();
    for x in missing(&a2.knots[along], &bs.knots[0], p, tol) {
        bs = insert_knot(&bs, 0, x);
    }
    // Same multiplicities now: adopt `a`'s exact values.
    bs.knots[0] = a2.knots[along].clone();
    *b = Grid::from_srf(&bs);
    Ok((a2, add_a.len()))
}

/// Orients `b` along the edge of `a` (`a`'s ends): its start nearest `a`'s start.
fn match_direction(a: &Grid, b: &mut Grid) {
    let (a0, a1) = a.ends();
    let (b0, b1) = b.ends();
    if norm(sub(a0, b0)) + norm(sub(a1, b1)) > norm(sub(a0, b1)) + norm(sub(a1, b0)) {
        b.reverse_along();
    }
}

/// The exact `brep_data` recipe of one untrimmed face.
pub(super) fn face_recipe(s: &Srf) -> Value {
    let ons = |t: &[f64]| t[1..t.len() - 1].to_vec();
    let edge = |deg: usize, knots: &[f64], poles: Vec<P3>| {
        json!({"ctype": "nurbs", "degree": deg, "poles": poles,
            "weights": vec![1.0; poles.len()], "knots": ons(knots), "periodic": false})
    };
    let (nu, nv) = (s.n[0], s.n[1]);
    let row = |j: usize| (0..nu).map(|i| s.at(i, j)).collect::<Vec<_>>();
    let col = |i: usize| (0..nv).map(|j| s.at(i, j)).collect::<Vec<_>>();
    let edges = vec![
        edge(s.deg[0], &s.knots[0], row(0)),
        edge(s.deg[1], &s.knots[1], col(nu - 1)),
        edge(s.deg[0], &s.knots[0], row(nv - 1)),
        edge(s.deg[1], &s.knots[1], col(0)),
    ];
    let poles: Vec<Vec<P3>> = (0..nu).map(col).collect();
    let weights: Vec<Vec<f64>> = (0..nu).map(|_| vec![1.0; nv]).collect();
    json!({"kind": "brep_data", "data": {"edges": edges, "faces": [{
        "surface": {"degree_u": s.deg[0], "degree_v": s.deg[1], "poles": poles,
            "weights": weights, "knots_u": ons(&s.knots[0]), "knots_v": ons(&s.knots[1])},
        "reversed": false,
        "loops": [{"outer": true, "trims": [[0, false], [1, false], [2, true], [3, true]]}]}]}})
}

fn pt(v: &Value) -> Option<P3> {
    let a = v.as_array()?;
    if a.len() != 3 {
        return None;
    }
    Some([a[0].as_f64()?, a[1].as_f64()?, a[2].as_f64()?])
}

/// openNURBS knots (`n + p - 1`) to a full clamped vector.
fn full(t: &[f64]) -> Vec<f64> {
    let mut out = Vec::with_capacity(t.len() + 2);
    out.push(t[0]);
    out.extend_from_slice(t);
    out.push(t[t.len() - 1]);
    out
}

fn bilinear(c: [P3; 4]) -> Srf {
    // u: c0 -> c1, v: c0 -> c3.
    Srf {
        deg: [1, 1],
        n: [2, 2],
        knots: [vec![0.0, 0.0, 1.0, 1.0], vec![0.0, 0.0, 1.0, 1.0]],
        p: vec![c[0], c[3], c[1], c[2]],
    }
}

/// The straight segment of a typed curve, if it is one.
fn segment(c: &Value) -> Option<(P3, P3)> {
    match c["ctype"].as_str()? {
        "line" => Some((pt(&c["a"])?, pt(&c["b"])?)),
        "polyline" => {
            let p = c["points"].as_array()?;
            (p.len() == 2).then_some(())?;
            Some((pt(&p[0])?, pt(&p[1])?))
        }
        _ => None,
    }
}

/// Four chained straight segments' corners.
fn quad(segs: &[(P3, P3)], tol: f64) -> Option<[P3; 4]> {
    if segs.len() != 4 {
        return None;
    }
    for k in 0..4 {
        if norm(sub(segs[k].1, segs[(k + 1) % 4].0)) > tol {
            return None;
        }
    }
    Some([segs[0].0, segs[1].0, segs[2].0, segs[3].0])
}

/// A recipe's one untrimmed non-rational face as a B-spline; anything else is refused by
/// name (`what: name: ...`).
pub(super) fn srf_of_recipe(a: &Value, what: &str, name: &str) -> Result<Srf, String> {
    let refuse = |why: &str| format!("{what}: {name}: {why}. Nothing was changed.");
    let kind = a["kind"].as_str().unwrap_or("");
    let tol = 1e-9;
    let mut s = match kind {
        "brep_data" => {
            let faces = a["data"]["faces"].as_array().map_or(&[][..], Vec::as_slice);
            if faces.len() != 1 {
                return Err(refuse(
                    "only a single surface is supported, not a polysurface",
                ));
            }
            let f = &faces[0];
            let srf = &f["surface"];
            let du = srf["degree_u"]
                .as_u64()
                .ok_or_else(|| refuse("malformed surface"))? as usize;
            let dv = srf["degree_v"]
                .as_u64()
                .ok_or_else(|| refuse("malformed surface"))? as usize;
            let rows = srf["poles"]
                .as_array()
                .ok_or_else(|| refuse("malformed surface"))?;
            let nu = rows.len();
            let nv = rows.first().and_then(Value::as_array).map_or(0, Vec::len);
            let mut p = Vec::with_capacity(nu * nv);
            for (i, r) in rows.iter().enumerate() {
                let r = r
                    .as_array()
                    .filter(|r| r.len() == nv)
                    .ok_or_else(|| refuse("malformed surface"))?;
                for (j, q) in r.iter().enumerate() {
                    let w = srf["weights"][i][j].as_f64().unwrap_or(1.0);
                    if w != 1.0 {
                        return Err(refuse(
                            "rational surfaces are not implemented yet (the weights must be 1)",
                        ));
                    }
                    p.push(pt(q).ok_or_else(|| refuse("malformed surface"))?);
                }
            }
            let kn = |k: &str| -> Option<Vec<f64>> {
                srf[k].as_array()?.iter().map(Value::as_f64).collect()
            };
            let (ku, kv) = (
                kn("knots_u").ok_or_else(|| refuse("malformed surface"))?,
                kn("knots_v").ok_or_else(|| refuse("malformed surface"))?,
            );
            if du == 0 || dv == 0 || ku.len() != nu + du - 1 || kv.len() != nv + dv - 1 {
                return Err(refuse("malformed surface"));
            }
            let (ku, kv) = (full(&ku), full(&kv));
            let clamped = |t: &[f64], d: usize| {
                t[..=d].iter().all(|x| *x == t[0])
                    && t[t.len() - 1 - d..].iter().all(|x| *x == t[t.len() - 1])
            };
            if !clamped(&ku, du) || !clamped(&kv, dv) {
                return Err(refuse(
                    "periodic or unclamped surfaces are not implemented yet",
                ));
            }
            let s = Srf {
                deg: [du, dv],
                n: [nu, nv],
                knots: [ku, kv],
                p,
            };
            // Untrimmed: one loop of four edges whose ends are the surface's corners.
            let loops = f["loops"].as_array().map_or(0, Vec::len);
            let trims = f["loops"][0]["trims"].as_array().map_or(0, Vec::len);
            let corners = [
                s.at(0, 0),
                s.at(nu - 1, 0),
                s.at(nu - 1, nv - 1),
                s.at(0, nv - 1),
            ];
            let tol = 1e-7 * s.size();
            let on_corner = |q: P3| corners.iter().any(|c| norm(sub(*c, q)) <= tol);
            let edges_ok = a["data"]["edges"].as_array().is_some_and(|es| {
                es.iter().all(|e| {
                    let ps = e["poles"].as_array();
                    ps.and_then(|ps| {
                        Some(on_corner(pt(ps.first()?)?) && on_corner(pt(ps.last()?)?))
                    })
                    .unwrap_or(false)
                })
            });
            if loops != 1 || trims != 4 || !edges_ok {
                return Err(refuse("trimmed surfaces are not implemented yet (the edge must be an untrimmed boundary)"));
            }
            s
        }
        "loft" if a["style"] == "Straight" => {
            let cs = a["curves"].as_array().map_or(&[][..], Vec::as_slice);
            match cs
                .iter()
                .map(segment)
                .collect::<Option<Vec<_>>>()
                .as_deref()
            {
                Some([(a0, a1), (b0, b1)]) => bilinear([*a0, *a1, *b1, *b0]),
                _ => {
                    return Err(refuse(
                        "only a straight loft between two lines is supported",
                    ))
                }
            }
        }
        "planar_face" | "edge_surface" => {
            let segs: Option<Vec<(P3, P3)>> = if kind == "planar_face" {
                let loops = a["loops"].as_array().map_or(&[][..], Vec::as_slice);
                if loops.len() != 1 {
                    None
                } else {
                    let l = loops[0].as_array().map_or(&[][..], Vec::as_slice);
                    match l {
                        [c] if c["ctype"] == "polyline" => c["points"].as_array().and_then(|p| {
                            let p: Option<Vec<P3>> = p.iter().map(pt).collect();
                            let p = p?;
                            (p.len() == 5).then(|| (0..4).map(|k| (p[k], p[k + 1])).collect())
                        }),
                        _ => l.iter().map(segment).collect(),
                    }
                }
            } else {
                a["curves"]
                    .as_array()
                    .and_then(|c| c.iter().map(segment).collect())
            };
            let size = segs.as_ref().map_or(1.0, |s| {
                s.iter()
                    .map(|(a, b)| norm(*a).max(norm(*b)))
                    .fold(1.0, f64::max)
            });
            let Some(c) = segs.as_deref().and_then(|s| quad(s, tol * size)) else {
                return Err(refuse(
                    "only four-sided surfaces with straight edges, lofts and exact NURBS \
                     surfaces are supported (trimmed surfaces are not implemented yet)",
                ));
            };
            if kind == "planar_face" {
                // A bilinear patch covers a planar quad exactly only when it is convex.
                let n0 = cross(sub(c[1], c[0]), sub(c[3], c[0]));
                let convex = (0..4).all(|k| {
                    let e = cross(sub(c[(k + 1) % 4], c[k]), sub(c[(k + 3) % 4], c[k]));
                    let e2 = cross(
                        sub(c[k], c[(k + 1) % 4]),
                        sub(c[(k + 2) % 4], c[(k + 1) % 4]),
                    );
                    dot(e, n0) > 0.0 && dot(e2, n0) < 0.0
                });
                if !convex {
                    return Err(refuse("a non-convex planar face is not implemented yet"));
                }
            }
            bilinear(c)
        }
        "" => return Err(refuse("not a surface")),
        other => {
            return Err(refuse(&format!(
                "a {other} surface is not implemented yet (exact NURBS surfaces, straight \
                 lofts and four-sided planar surfaces are)"
            )))
        }
    };
    if let Some(m) = a.get("xform").filter(|m| !m.is_null()) {
        let m: Vec<f64> = m
            .as_array()
            .and_then(|m| m.iter().map(Value::as_f64).collect())
            .filter(|m: &Vec<f64>| m.len() == 16)
            .ok_or_else(|| refuse("malformed placement"))?;
        if m[12] != 0.0 || m[13] != 0.0 || m[14] != 0.0 || m[15] != 1.0 {
            return Err(refuse("a projective placement is not supported"));
        }
        for q in &mut s.p {
            let [x, y, z] = *q;
            *q = [
                m[0] * x + m[1] * y + m[2] * z + m[3],
                m[4] * x + m[5] * y + m[6] * z + m[7],
                m[8] * x + m[9] * y + m[10] * z + m[11],
            ];
        }
    }
    Ok(s)
}

/// A host NURBS curve evaluated at `t` (homogeneous, openNURBS knots).
fn host_curve_at(c: &NurbsCurve, t: f64) -> P3 {
    let p = c.order - 1;
    let k = full(&c.knots);
    let h: Vec<[f64; 4]> = c
        .cvs
        .chunks_exact(4)
        .map(|h| [h[0], h[1], h[2], h[3]])
        .collect();
    let xyz: Vec<P3> = h.iter().map(|h| [h[0], h[1], h[2]]).collect();
    let w: Vec<P3> = h.iter().map(|h| [h[3], 0.0, 0.0]).collect();
    let a = curve_eval(p, &k, &xyz, t);
    let b = curve_eval(p, &k, &w, t)[0];
    mul(a, 1.0 / b)
}

/// Which boundary of `s` the picked exact edge `e` is (its ends and middle lie on it).
pub(super) fn side_of_edge(s: &Srf, e: &NurbsCurve) -> Option<Side> {
    let p = e.order - 1;
    let (t0, t1) = (e.knots[p - 1], e.knots[e.knots.len() - p]);
    let (ea, eb, em) = (
        host_curve_at(e, t0),
        host_curve_at(e, t1),
        host_curve_at(e, 0.5 * (t0 + t1)),
    );
    let tol = 1e-6 * s.size();
    let mut best: Option<(f64, Side)> = None;
    for side in SIDES {
        let g = grid(s, side);
        let (a, b) = g.ends();
        let ends = (norm(sub(a, ea)) + norm(sub(b, eb))).min(norm(sub(a, eb)) + norm(sub(b, ea)));
        if ends > 2.0 * tol {
            continue;
        }
        let row: Vec<P3> = g.p.iter().map(|r| r[0]).collect();
        let (d0, d1) = (
            g.knots[0][g.deg[0]],
            g.knots[0][g.knots[0].len() - 1 - g.deg[0]],
        );
        let mid = (0..=256)
            .map(|k| {
                curve_eval(
                    g.deg[0],
                    &g.knots[0],
                    &row,
                    d0 + (d1 - d0) * k as f64 / 256.0,
                )
            })
            .map(|q| norm(sub(q, em)))
            .fold(f64::INFINITY, f64::min);
        let score = ends + mid;
        if mid <= 1e-2 * norm(sub(a, b)).max(tol) && best.is_none_or(|(s0, _)| score < s0) {
            best = Some((score, side));
        }
    }
    best.map(|(_, s)| s)
}

/// BlendSrf's surface between edge `a` of `sa` and edge `b` of `sb`.
pub(super) fn blend(
    sa: &Srf,
    a: Side,
    sb: &Srf,
    b: Side,
    k: [usize; 2],
    bulge: [f64; 2],
) -> Result<Srf, String> {
    let what = "BlendSrf";
    let mut gb = grid(sb, b);
    let ga0 = grid(sa, a);
    match_direction(&ga0, &mut gb);
    let (sa2, _) = merge_along(sa, a.along, &mut gb, what)?;
    let ga = grid(&sa2, a);
    for (g, kk) in [(&ga, k[0]), (&gb, k[1])] {
        // A degree-1 direction has S_vv = 0 exactly, so two rows carry Curvature too.
        if g.p[0].len() < kk.min(g.deg[1]) + 1 {
            return Err(format!(
                "{what}: a surface has too few control rows across the edge for that \
                 continuity. Nothing was created."
            ));
        }
    }
    let na = ga.p.len();
    let gap = (0..na)
        .map(|i| norm(sub(ga.p[i][0], gb.p[i][0])))
        .sum::<f64>()
        / na as f64;
    if gap <= 1e-9 * sa.size() {
        return Err(format!(
            "{what}: the edges touch -- there is no gap to blend. Nothing was created."
        ));
    }
    let da = ga.cross_derivatives();
    let db = gb.cross_derivatives();
    let scale = |d: &[[P3; 2]], bulge: f64| -> Result<f64, String> {
        let m = d.iter().map(|x| norm(x[0])).sum::<f64>() / d.len() as f64;
        if m <= 1e-12 * gap {
            return Err(format!(
                "{what}: a surface is degenerate at the edge. Nothing was created."
            ));
        }
        Ok(bulge * gap / m)
    };
    let s0 = scale(&da, bulge[0])?;
    let s1 = scale(&db, bulge[1])?;
    let n = k[0] + k[1] + 1;
    let nf = n as f64;
    let mut p = Vec::with_capacity(na * (n + 1));
    for i in 0..na {
        let mut q = vec![[0.0; 3]; n + 1];
        q[0] = ga.p[i][0];
        q[n] = gb.p[i][0];
        if k[0] >= 1 {
            q[1] = add(q[0], mul(da[i][0], -s0 / nf));
        }
        if k[0] >= 2 {
            q[2] = add(
                sub(mul(q[1], 2.0), q[0]),
                mul(da[i][1], s0 * s0 / (nf * (nf - 1.0))),
            );
        }
        if k[1] >= 1 {
            q[n - 1] = sub(q[n], mul(db[i][0], s1 / nf));
        }
        if k[1] >= 2 {
            q[n - 2] = add(
                sub(mul(q[n - 1], 2.0), q[n]),
                mul(db[i][1], s1 * s1 / (nf * (nf - 1.0))),
            );
        }
        p.extend(q);
    }
    let mut kv = vec![0.0; n + 1];
    kv.extend(vec![1.0; n + 1]);
    Ok(Srf {
        deg: [ga.deg[0], n],
        n: [na, n + 1],
        knots: [ga.knots[0].clone(), kv],
        p,
    })
}

/// MatchSrf: `s` changed at edge `a` to meet edge `b` of `t` with continuity `k`, the
/// opposite edge's `keep` rows untouched. Returns the new surface and how many knots it
/// took (0: every other control row is bit-identical).
pub(super) fn match_srf(
    s: &Srf,
    a: Side,
    t: &Srf,
    b: Side,
    k: usize,
    keep: Option<usize>,
) -> Result<(Srf, usize), String> {
    let what = "MatchSrf";
    let across = s.n[1 - a.along];
    let need = k + 1 + keep.map_or(0, |p| p + 1);
    if across < need {
        return Err(format!(
            "{what}: the surface has {across} control rows across the edge; that continuity \
             and the preserved other end need {need} (degree elevation is not implemented \
             yet). Nothing was changed."
        ));
    }
    if k == 2 && s.deg[1 - a.along] < 2 {
        return Err(format!(
            "{what}: Curvature needs degree 2 or more across the edge (the surface is degree \
             {}); degree elevation is not implemented yet. Nothing was changed.",
            s.deg[1 - a.along]
        ));
    }
    let mut gt = grid(t, b);
    match_direction(&grid(s, a), &mut gt);
    let (s2, inserted) = merge_along(s, a.along, &mut gt, what)?;
    let gs = grid(&s2, a);
    let dt = gt.cross_derivatives();
    let (ps, kt) = (gs.deg[1], &gs.knots[1]);
    let a_s = ps as f64 / (kt[ps + 1] - kt[1]);
    let mut out = s2.clone();
    let na = gs.p.len();
    let old1 = (0..na)
        .map(|i| norm(sub(gs.p[i][1], gs.p[i][0])))
        .sum::<f64>()
        / na as f64;
    let mean_t = dt.iter().map(|d| norm(d[0])).sum::<f64>() / na as f64;
    if k >= 1 && mean_t <= 1e-12 * s.size() {
        return Err(format!(
            "{what}: the target surface is degenerate at the edge. Nothing was changed."
        ));
    }
    // S_v = -c T_v with c keeping the mean second-row spacing.
    let c = old1 * a_s / mean_t.max(f64::MIN_POSITIVE);
    for ((d, row), idx) in dt.iter().zip(&gt.p).zip(&gs.index) {
        let r0 = row[0];
        out.p[idx[0]] = r0;
        if k >= 1 {
            let r1 = add(r0, mul(d[0], -c / a_s));
            out.p[idx[1]] = r1;
            if k >= 2 {
                let b = (ps * (ps - 1)) as f64 / (kt[ps + 1] - kt[2]);
                let h1 = kt[ps + 1] - kt[1];
                let h2 = kt[ps + 2] - kt[2];
                let want = mul(d[1], c * c / b);
                out.p[idx[2]] = add(r1, mul(add(want, mul(sub(r1, r0), 1.0 / h1)), h2));
            }
        }
    }
    Ok((out, inserted))
}

fn object<'a>(doc: &'a Document, name: &str, what: &str) -> Result<&'a Geometry, String> {
    doc.objects
        .iter()
        .find(|o| o.id_string() == name)
        .map(|o| &o.geometry)
        .ok_or_else(|| format!("{what}: {name}: no longer in the document"))
}

/// The picked surface and which of its boundaries edge `edge` (1-based) is.
fn picked(doc: &Document, name: &str, edge: u32, what: &str) -> Result<(Srf, Side), String> {
    let Geometry::Solid(src) = object(doc, name, what)? else {
        return Err(format!(
            "{what}: {name}: pick an edge of an exact surface (openNURBS surfaces are not \
             converted yet)"
        ));
    };
    let crate::exact::Source::Recipe(j) = src else {
        return Err(format!(
            "{what}: {name}: an exact object without a recipe is not supported yet"
        ));
    };
    let a: Value = serde_json::from_str(j).map_err(|e| e.to_string())?;
    let s = srf_of_recipe(&a, what, name)?;
    let edges = crate::exact::edge_curves(src)?;
    let e = edges
        .get(edge as usize - 1)
        .ok_or_else(|| format!("{what}: {name} has no edge {edge}"))?;
    let side = side_of_edge(&s, e).ok_or_else(|| {
        format!(
            "{what}: edge {edge} of {name} is not an untrimmed boundary of the surface. \
             Nothing was changed."
        )
    })?;
    Ok((s, side))
}

/// BlendSrf's / MatchSrf's exact result: the made geometry and the replaced objects.
pub(super) fn built(
    doc: &Document,
    r: &SurfaceRequest,
) -> Result<(Vec<Geometry>, Vec<String>), String> {
    let what = if r.command == CommandId::BlendSrf {
        "BlendSrf"
    } else {
        "MatchSrf"
    };
    let ([n0, n1], [e0, e1]) = (
        <[String; 2]>::try_from(r.names.clone()).map_err(|_| format!("{what}: pick two edges"))?,
        <[u32; 2]>::try_from(r.faces.clone()).map_err(|_| format!("{what}: pick two edges"))?,
    );
    let mut words = r.corners.split(' ');
    let w0 = order(words.next().unwrap_or("Tangency"), what)?;
    let w1 = order(words.next().unwrap_or("None"), what)?;
    let (s0, a) = picked(doc, &n0, e0, what)?;
    let (s1, b) = picked(doc, &n1, e1, what)?;
    if r.command == CommandId::BlendSrf {
        if w0 > 2 || w1 > 2 {
            return Err(format!("{what}: choose a continuity for both edges"));
        }
        let srf = blend(&s0, a, &s1, b, [w0, w1], [r.draft_deg, r.distance])?;
        let g = super::exact_solid(what, face_recipe(&srf))?;
        Ok((vec![g], Vec::new()))
    } else {
        if n0 == n1 {
            return Err(format!(
                "{what}: the target edge must belong to another surface. Nothing was changed."
            ));
        }
        let keep = (w1 <= 2).then_some(w1);
        let (srf, _) = match_srf(&s0, a, &s1, b, w0.min(2), keep)?;
        let g = super::exact_solid(what, face_recipe(&srf))?;
        Ok((vec![g], vec![n0]))
    }
}

impl super::App {
    /// BlendSrf / MatchSrf: an edge typed as `<object name>:<edge>` names its owner the
    /// way the document knows it (its id string), as a viewport pick already does.
    pub(super) fn edge_owners(&self, e: crate::commands::Effect) -> crate::commands::Effect {
        use crate::commands::Effect;
        match e {
            Effect::Surface(mut r)
                if matches!(r.command, CommandId::BlendSrf | CommandId::MatchSrf) =>
            {
                for n in &mut r.names {
                    if let Some((k, _)) = self.object_named(n) {
                        *n = self.scene.doc.objects[k as usize].id_string();
                    }
                }
                Effect::Surface(r)
            }
            other => other,
        }
    }
}

#[cfg(all(test, feature = "exact"))]
pub(super) mod app_tests {
    use super::*;
    use crate::app::tests::{app, last, solid, typed};
    use crate::app::App;

    /// The 1-based exact edge of `name` whose middle is nearest `p`.
    pub(in crate::app) fn edge_near(a: &App, name: &str, p: P3) -> u32 {
        let o = a
            .scene
            .doc
            .objects
            .iter()
            .find(|o| o.id_string() == name)
            .unwrap();
        let Geometry::Solid(src) = &o.geometry else {
            panic!("not exact")
        };
        let edges = crate::exact::edge_curves(src).unwrap();
        let d = |e: &NurbsCurve| {
            let q = e.order - 1;
            let (t0, t1) = (e.knots[q - 1], e.knots[e.knots.len() - q]);
            norm(sub(host_curve_at(e, 0.5 * (t0 + t1)), p))
        };
        (0..edges.len())
            .min_by(|i, j| d(&edges[*i]).total_cmp(&d(&edges[*j])))
            .unwrap() as u32
            + 1
    }

    pub(in crate::app) fn strip(y0: f64, y1: f64, z: f64) -> String {
        json!({"kind": "loft", "style": "Straight", "cap": false, "curves": [
            {"ctype": "line", "a": [0.0, y0, z], "b": [10.0, y0, z]},
            {"ctype": "line", "a": [0.0, y1, z], "b": [10.0, y1, z]}]})
        .to_string()
    }

    fn srf_named(a: &App, name: &str) -> Srf {
        let o = a
            .scene
            .doc
            .objects
            .iter()
            .find(|o| o.id_string() == name)
            .unwrap();
        let Geometry::Solid(crate::exact::Source::Recipe(j)) = &o.geometry else {
            panic!("{:?}", o.geometry)
        };
        srf_of_recipe(&serde_json::from_str(j).unwrap(), "T", name).unwrap()
    }

    /// BlendSrf in the app: ONE exact face whose edges are the picked edges, tangent to
    /// both planes; one Undo removes it and nothing else changed.
    #[test]
    fn blendsrf_makes_one_exact_tangent_face_and_one_undo() {
        let mut a = app();
        let sa = solid(&mut a, &strip(-5.0, 0.0, 0.0));
        let sb = solid(&mut a, &strip(4.0, 9.0, 2.0));
        let (ea, eb) = (
            edge_near(&a, &sa, [5.0, 0.0, 0.0]),
            edge_near(&a, &sb, [5.0, 4.0, 2.0]),
        );
        // The second edge is typed by its object's NAME.
        a.scene.selected = vec![1];
        typed(&mut a, "SetObjectName\nRight\n");
        a.scene.selected.clear();
        let before = a.scene.doc.objects.clone();
        typed(&mut a, &format!("BlendSrf\n{sa}:{ea}\nRight:{eb}\n"));
        assert_eq!(a.scene.doc.objects.len(), 3, "{:?}", a.hud.cmd.transcript());
        let made = a.scene.doc.objects[2].id_string();
        let s = srf_named(&a, &made);
        let bytes = crate::exact::brep_bytes(match &a.scene.doc.objects[2].geometry {
            Geometry::Solid(s) => s,
            _ => unreachable!(),
        })
        .unwrap();
        let i = super::super::effects_surfaces::inspect_brep(&bytes).unwrap();
        assert_eq!(i.face_count, 1, "{i:?}");
        let (u0, u1) = s.domain(0);
        for k in 0..=20 {
            let u = u0 + (u1 - u0) * k as f64 / 20.0;
            let x = 10.0 * k as f64 / 20.0;
            let (p0, p1) = (s.ders(u, 0.0), s.ders(u, 1.0));
            assert!(norm(sub(p0[0], [x, 0.0, 0.0])) < 1e-9, "{:?}", p0[0]);
            assert!(norm(sub(p1[0], [x, 4.0, 2.0])) < 1e-9, "{:?}", p1[0]);
            assert!(
                p0[2][2].abs() < 1e-12 && p1[2][2].abs() < 1e-12,
                "tangent to both planes"
            );
        }
        assert_eq!(
            &a.scene.doc.objects[..2],
            &before[..],
            "the inputs are untouched"
        );
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects, before, "{}", last(&a));
    }

    /// MatchSrf in the app: only the changed surface's edge rows move (the rest are
    /// bit-identical), its normals follow the target's along the seam, the target is
    /// byte-identical, and one Undo restores the original.
    #[test]
    fn matchsrf_changes_only_the_edge_rows_and_undoes_in_one_step() {
        let mut a = app();
        let target = face_recipe(&bez(3, 1, |u, v| [10.0 * u, -5.0 + 5.0 * v, 0.0]));
        let source = bez(3, 3, |u, v| {
            [10.0 * u, 1.0 + 4.0 * v, 0.5 * v + 0.3 * u * v]
        });
        let t = solid(&mut a, &target.to_string());
        let s = solid(&mut a, &face_recipe(&source).to_string());
        let (es, et) = (
            edge_near(&a, &s, [5.0, 1.0, 0.0]),
            edge_near(&a, &t, [5.0, 0.0, 0.0]),
        );
        let before = a.scene.doc.objects.clone();
        typed(&mut a, &format!("MatchSrf\n{s}:{es}\n{t}:{et}\n"));
        assert_eq!(a.scene.doc.objects.len(), 2, "{:?}", a.hud.cmd.transcript());
        assert_eq!(a.scene.doc.objects[0], before[0], "the target is unchanged");
        let m = srf_named(&a, &a.scene.doc.objects[1].id_string());
        let tn = srf_named(&a, &t);
        for i in 0..4 {
            for j in 2..4 {
                assert_eq!(m.at(i, j), source.at(i, j), "row {j} untouched");
            }
        }
        for k in 0..=20 {
            let f = k as f64 / 20.0;
            let dm = m.ders(f, 0.0);
            let dt = tn.ders(f, 1.0);
            assert!(norm(sub(dm[0], dt[0])) < 1e-9);
            let (nm, nt) = (cross(dm[1], dm[2]), cross(dt[1], dt[2]));
            assert!(
                norm(cross(nm, nt)) < 1e-9 * norm(nm) * norm(nt),
                "normals at {f}"
            );
        }
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects, before, "{}", last(&a));
    }

    /// A trimmed (round) source edge and a same-surface target are refused by name and
    /// change nothing.
    #[test]
    fn matchsrf_refuses_a_trimmed_edge_and_changes_nothing() {
        let mut a = app();
        let disc = json!({"kind": "planar_face", "loops": [[{"ctype": "circle",
            "center": [5.0, 3.0, 0.0], "normal": [0.0, 0.0, 1.0], "radius": 1.0}]]});
        let d = solid(&mut a, &disc.to_string());
        let t = solid(&mut a, &strip(-5.0, 0.0, 0.0));
        let et = edge_near(&a, &t, [5.0, 0.0, 0.0]);
        let before = a.scene.doc.objects.clone();
        typed(&mut a, &format!("MatchSrf\n{d}:1\n{t}:{et}\n"));
        assert!(
            a.hud
                .cmd
                .transcript()
                .iter()
                .any(|l| l.contains("not implemented yet")),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(a.scene.doc.objects, before);
    }

    fn bez(du: usize, dv: usize, f: impl Fn(f64, f64) -> P3) -> Srf {
        super::tests::bez(du, dv, f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A degree (du, dv) B-spline from a point function on a uniform Bezier net.
    pub(super) fn bez(du: usize, dv: usize, f: impl Fn(f64, f64) -> P3) -> Srf {
        let mut p = Vec::new();
        for i in 0..=du {
            for j in 0..=dv {
                p.push(f(i as f64 / du as f64, j as f64 / dv as f64));
            }
        }
        let k = |d: usize| {
            let mut v = vec![0.0; d + 1];
            v.extend(vec![1.0; d + 1]);
            v
        };
        Srf {
            deg: [du, dv],
            n: [du + 1, dv + 1],
            knots: [k(du), k(dv)],
            p,
        }
    }

    fn unit(a: P3) -> P3 {
        mul(a, 1.0 / norm(a))
    }

    /// The point / tangent / second derivative across the edge `side` at fraction `f`
    /// along it (`S`, `S_along`, `S_across` into the surface, `S_across_across`).
    fn edge_frame(s: &Srf, side: Side, f: f64) -> [P3; 4] {
        let g = grid(s, side).as_srf();
        let (u0, u1) = g.domain(0);
        let v0 = g.domain(1).0;
        let d = g.ders(u0 + f * (u1 - u0), v0);
        [d[0], d[1], d[2], d[5]]
    }

    /// The normal curvature of `s` in its across direction at the edge.
    fn kn(fr: &[P3; 4], n: P3) -> f64 {
        dot(fr[3], n) / dot(fr[2], fr[2])
    }

    fn plane(x0: f64, x1: f64, y0: f64, y1: f64, z: f64) -> Srf {
        bilinear([[x0, y0, z], [x1, y0, z], [x1, y1, z], [x0, y1, z]])
    }

    const NEAR: Side = Side {
        along: 0,
        far: false,
    };
    const FAR: Side = Side {
        along: 0,
        far: true,
    };

    /// Gauss-Legendre area of a surface over its domain (exact for these polynomials).
    fn area(s: &Srf) -> f64 {
        let g = [
            (-0.906_179_845_938_664, 0.236_926_885_056_189),
            (-0.538_469_310_105_683, 0.478_628_670_499_366),
            (0.0, 0.568_888_888_888_889),
            (0.538_469_310_105_683, 0.478_628_670_499_366),
            (0.906_179_845_938_664, 0.236_926_885_056_189),
        ];
        let (u0, u1) = s.domain(0);
        let (v0, v1) = s.domain(1);
        let mut a = 0.0;
        for (x, wx) in g {
            for (y, wy) in g {
                let u = u0 + (u1 - u0) * (x + 1.0) / 2.0;
                let v = v0 + (v1 - v0) * (y + 1.0) / 2.0;
                let d = s.ders(u, v);
                a += wx * wy * norm(cross(d[1], d[2])) * (u1 - u0) * (v1 - v0) / 4.0;
            }
        }
        a
    }

    /// Acceptance: coplanar planes with a gap of 4 and edges of length 10 blend (G1) into
    /// a planar surface of area 40 whose edges coincide with the inputs.
    #[test]
    fn coplanar_gap_blends_into_the_exact_planar_strip() {
        let a = plane(0.0, 10.0, -5.0, 0.0, 0.0);
        let b = plane(0.0, 10.0, 4.0, 9.0, 0.0);
        let s = blend(&a, FAR, &b, NEAR, [1, 1], [1.0, 1.0]).unwrap();
        assert_eq!(s.deg[1], 3, "Tangency at both ends is cubic across");
        assert!(s.p.iter().all(|q| q[2].abs() < 1e-12), "planar");
        assert!((area(&s) - 40.0).abs() < 1e-9, "area {}", area(&s));
        for k in 0..=20 {
            let f = k as f64 / 20.0;
            let e = s.ders(f, 0.0)[0];
            let want = edge_frame(&a, FAR, f)[0];
            assert!(norm(sub(e, want)) < 1e-9, "{e:?} {want:?}");
            let e = s.ders(f, 1.0)[0];
            assert!(norm(sub(e, [10.0 * f, 4.0, 0.0])) < 1e-9, "{e:?}");
        }
    }

    /// Acceptance: planes z=0 and z=2 with facing edges, G1: the cross-tangent is
    /// horizontal at both ends and the middle is at z=1 by symmetry; G2 has zero normal
    /// curvature at both edges where G1 does not (the guard).
    #[test]
    fn offset_planes_blend_tangent_and_curvature_continuous() {
        let a = plane(0.0, 10.0, -5.0, 0.0, 0.0);
        let b = plane(0.0, 10.0, 4.0, 9.0, 2.0);
        let g1 = blend(&a, FAR, &b, NEAR, [1, 1], [1.0, 1.0]).unwrap();
        for f in [0.0, 0.37, 1.0] {
            for v in [0.0, 1.0] {
                let d = g1.ders(f, v);
                assert!(
                    d[2][2].abs() < 1e-12 * norm(d[2]),
                    "tangent at v={v}: {:?}",
                    d[2]
                );
                assert!(d[2][1] > 0.0);
            }
            assert!((g1.ders(f, 0.5)[0][2] - 1.0).abs() < 1e-12);
        }
        let n = [0.0, 0.0, 1.0];
        let g2 = blend(&a, FAR, &b, NEAR, [2, 2], [1.0, 1.0]).unwrap();
        assert_eq!(g2.deg[1], 5);
        for f in [0.0, 0.5, 0.91] {
            for v in [0.0, 1.0] {
                let d2 = g2.ders(f, v);
                let k2 = dot(d2[5], n) / dot(d2[2], d2[2]);
                assert!(k2.abs() < 1e-9, "G2 curvature {k2} at v={v}");
                let d1 = g1.ders(f, v);
                let k1 = dot(d1[5], n) / dot(d1[2], d1[2]);
                assert!(k1.abs() > 1e-3, "G1 alone bends at the edge ({k1})");
            }
        }
    }

    /// G2 against CURVED edges: the blend's normal curvature across each edge equals the
    /// surface's at 11 samples, including between control points (1e-8).
    #[test]
    fn curvature_blend_matches_curved_surfaces() {
        let a = bez(3, 2, |u, v| {
            [
                10.0 * u,
                -5.0 + 5.0 * v,
                2.0 * (1.0 - v) * (1.0 - v) + u * u,
            ]
        });
        let b = bez(3, 3, |u, v| {
            [10.0 * u, 4.0 + 5.0 * v, 3.0 + v * v * v - 2.0 * v + u]
        });
        let s = blend(&a, FAR, &b, NEAR, [2, 2], [1.0, 0.8]).unwrap();
        for k in 0..=10 {
            let f = k as f64 / 10.0;
            let fa = edge_frame(&a, FAR, f);
            let fs = edge_frame(&s, NEAR, f);
            assert!(norm(sub(fa[0], fs[0])) < 1e-12);
            let n = unit(cross(fa[1], fa[2]));
            let ns = unit(cross(fs[1], fs[2]));
            assert!(norm(cross(n, ns)) < 1e-9, "G1 at the first edge");
            assert!(
                (kn(&fa, n) - kn(&fs, n)).abs() < 1e-8,
                "G2 at the first edge"
            );
            let fb = edge_frame(&b, NEAR, f);
            let fs = edge_frame(&s, FAR, f);
            assert!(norm(sub(fb[0], fs[0])) < 1e-12);
            let n = unit(cross(fb[1], fb[2]));
            assert!(
                norm(cross(n, unit(cross(fs[1], fs[2])))) < 1e-9,
                "G1 at the second"
            );
            assert!((kn(&fb, n) - kn(&fs, n)).abs() < 1e-8, "G2 at the second");
        }
    }

    /// Acceptance: Position between parallel edges is ruled (degree 1 across).
    #[test]
    fn position_blend_is_ruled() {
        let a = plane(0.0, 10.0, -5.0, 0.0, 0.0);
        let b = plane(0.0, 10.0, 4.0, 9.0, 2.0);
        let s = blend(&a, FAR, &b, NEAR, [0, 0], [1.0, 1.0]).unwrap();
        assert_eq!((s.deg[1], s.n[1]), (1, 2));
    }

    /// Reversed edge directions and different knots along the edges are made compatible
    /// exactly (the blend's edges still coincide with each input edge).
    #[test]
    fn reversed_and_refined_edges_are_merged_exactly() {
        let a = plane(0.0, 10.0, -5.0, 0.0, 0.0);
        // b runs the other way along x and carries an extra knot.
        let mut b = bez(1, 1, |u, v| [10.0 - 10.0 * u, 4.0 + 5.0 * v, 1.0]);
        b = insert_knot(&b, 0, 0.3);
        let s = blend(&a, FAR, &b, NEAR, [1, 1], [1.0, 1.0]).unwrap();
        assert_eq!(s.n[0], 3, "a refined to b's knots");
        for k in 0..=20 {
            let f = k as f64 / 20.0;
            let e = s.ders(f, 1.0)[0];
            assert!(
                (e[1] - 4.0).abs() < 1e-12 && (e[2] - 1.0).abs() < 1e-12,
                "{e:?}"
            );
            let e0 = s.ders(f, 0.0)[0];
            assert!(norm(sub(e0, [10.0 * f, 0.0, 0.0])) < 1e-12, "{e0:?}");
        }
        assert!(blend(
            &a,
            FAR,
            &bez(2, 1, |u, v| [u, v + 3.0, 0.0]),
            NEAR,
            [1, 1],
            [1.0; 2]
        )
        .unwrap_err()
        .contains("degree elevation is not implemented yet"));
    }

    /// A source patch one unit from a target plane's edge.
    fn match_pair() -> (Srf, Srf) {
        let t = bez(3, 1, |u, v| [10.0 * u, -5.0 + 5.0 * v, 0.0]);
        let s = bez(3, 3, |u, v| {
            [10.0 * u, 1.0 + 4.0 * v, 0.5 * v + 0.3 * u * v]
        });
        (s, t)
    }

    /// Acceptance: Position makes the edges coincide at 20 samples (1e-9); only the edge
    /// row moves.
    #[test]
    fn match_position_copies_the_edge_and_moves_one_row() {
        let (s, t) = match_pair();
        let (m, ins) = match_srf(&s, NEAR, &t, FAR, 0, None).unwrap();
        assert_eq!(ins, 0);
        for k in 0..=20 {
            let f = k as f64 / 20.0;
            assert!(norm(sub(edge_frame(&m, NEAR, f)[0], edge_frame(&t, FAR, f)[0])) < 1e-9);
        }
        for i in 0..4 {
            for j in 1..4 {
                assert_eq!(m.at(i, j), s.at(i, j), "row {j} untouched");
            }
        }
    }

    /// Acceptance: Tangency makes the unit normals agree along the seam, also between
    /// control points (1e-9); rows 2 and 3 are bit-identical.
    #[test]
    fn match_tangency_aligns_normals_everywhere_on_the_seam() {
        let (s, t) = match_pair();
        let (m, _) = match_srf(&s, NEAR, &t, FAR, 1, None).unwrap();
        for k in 0..=40 {
            let f = k as f64 / 40.0;
            let fm = edge_frame(&m, NEAR, f);
            let ft = edge_frame(&t, FAR, f);
            let nm = unit(cross(fm[1], fm[2]));
            let nt = unit(cross(ft[1], ft[2]));
            assert!(norm(cross(nm, nt)) < 1e-9, "normals at {f}: {nm:?} {nt:?}");
            assert!(
                dot(fm[2], ft[2]) < 0.0,
                "the surface continues past the seam, never folds back"
            );
        }
        for i in 0..4 {
            for j in 2..4 {
                assert_eq!(m.at(i, j), s.at(i, j));
            }
        }
        // The unmatched source really was not tangent (guards the test).
        let fs = edge_frame(&s, NEAR, 0.5);
        assert!(unit(cross(fs[1], fs[2]))[2] < 0.999);
    }

    /// Acceptance: Curvature against a curved polynomial patch: normal curvatures across
    /// the seam agree (1e-8); a Tangency match fails this.
    #[test]
    fn match_curvature_agrees_where_tangency_does_not() {
        let t = bez(2, 2, |u, v| {
            [
                10.0 * u,
                -5.0 + 5.0 * v,
                3.0 * (1.0 - v) * (1.0 - v) + 0.5 * u * u,
            ]
        });
        let s = bez(2, 4, |u, v| [10.0 * u, 1.0 + 4.0 * v, 0.5 * v + 0.2 * u]);
        let (m2, _) = match_srf(&s, NEAR, &t, FAR, 2, None).unwrap();
        let (m1, _) = match_srf(&s, NEAR, &t, FAR, 1, None).unwrap();
        let mut worst1: f64 = 0.0;
        for k in 0..=20 {
            let f = k as f64 / 20.0;
            let ft = edge_frame(&t, FAR, f);
            let n = unit(cross(ft[1], ft[2]));
            let f2 = edge_frame(&m2, NEAR, f);
            assert!((kn(&ft, n) - kn(&f2, n)).abs() < 1e-8, "G2 at {f}");
            // Stronger: the edge is a linear reparametrisation to second order
            // (S_v = -c T_v, S_vv = c^2 T_vv), not only equal normal curvature.
            let c = norm(f2[2]) / norm(ft[2]);
            assert!(
                norm(add(f2[2], mul(ft[2], c))) < 1e-9 * norm(f2[2]),
                "S_v at {f}"
            );
            assert!(
                norm(sub(f2[3], mul(ft[3], c * c))) < 1e-8 * norm(ft[3]).max(1.0),
                "S_vv at {f}"
            );
            worst1 = worst1.max((kn(&ft, n) - kn(&edge_frame(&m1, NEAR, f), n)).abs());
        }
        assert!(
            worst1 > 1e-3,
            "a Tangency match is not curvature continuous ({worst1})"
        );
    }

    /// Acceptance: Preserve other end = Tangency leaves the opposite two control rows
    /// bit-identical; too few rows is refused by name.
    #[test]
    fn match_preserves_the_other_end_and_refuses_too_few_rows() {
        let (s, t) = match_pair();
        let (m, _) = match_srf(&s, NEAR, &t, FAR, 1, Some(1)).unwrap();
        for i in 0..4 {
            assert_eq!((m.at(i, 2), m.at(i, 3)), (s.at(i, 2), s.at(i, 3)));
        }
        let e = match_srf(&s, NEAR, &t, FAR, 2, Some(1)).unwrap_err();
        assert!(
            e.contains("need 5") && e.contains("not implemented yet"),
            "{e}"
        );
    }

    /// The four boundaries are found from a picked edge's ends and middle.
    #[test]
    fn a_picked_edge_names_its_boundary() {
        let s = bez(2, 1, |u, v| [10.0 * u, 4.0 * v, u * (1.0 - u)]);
        let curve = |pts: &[P3]| NurbsCurve {
            order: pts.len(),
            knots: {
                let d = pts.len() - 1;
                let mut k = vec![0.0; d];
                k.extend(vec![1.0; d]);
                k
            },
            cvs: pts.iter().flat_map(|p| [p[0], p[1], p[2], 1.0]).collect(),
            rational: false,
        };
        let row0 = curve(&[s.at(0, 0), s.at(1, 0), s.at(2, 0)]);
        assert_eq!(side_of_edge(&s, &row0), Some(SIDES[0]));
        let col_far = curve(&[s.at(2, 1), s.at(2, 0)]);
        assert_eq!(side_of_edge(&s, &col_far), Some(SIDES[1]));
        let row1 = curve(&[s.at(2, 1), s.at(1, 1), s.at(0, 1)]);
        assert_eq!(side_of_edge(&s, &row1), Some(SIDES[2]));
        let off = curve(&[[0.0, 2.0, 0.0], [10.0, 2.0, 0.0]]);
        assert_eq!(side_of_edge(&s, &off), None);
    }

    /// Straight lofts, four-sided planar faces and brep_data faces read exactly; a
    /// rational or trimmed face and a non-convex quad are refused by name.
    #[test]
    fn recipes_read_as_exact_bsplines_or_refuse() {
        let loft = json!({"kind": "loft", "style": "Straight", "cap": false, "curves": [
            {"ctype": "line", "a": [0, 0, 0], "b": [4, 0, 0]},
            {"ctype": "line", "a": [0, 3, 0], "b": [4, 3, 0]}],
            "xform": [1, 0, 0, 10, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1]});
        let s = srf_of_recipe(&loft, "T", "a").unwrap();
        assert_eq!(s.ders(1.0, 1.0)[0], [14.0, 3.0, 0.0], "placement applied");
        let face = face_recipe(&bez(2, 3, |u, v| [u, v, u * v]));
        let back = srf_of_recipe(&face, "T", "b").unwrap();
        assert_eq!(
            back,
            bez(2, 3, |u, v| [u, v, u * v]),
            "brep_data round trip"
        );
        let mut rational = face.clone();
        rational["data"]["faces"][0]["surface"]["weights"][1][1] = json!(0.5);
        assert!(srf_of_recipe(&rational, "T", "c")
            .unwrap_err()
            .contains("rational"));
        let mut trimmed = face.clone();
        trimmed["data"]["edges"][0]["poles"][0] = json!([0.5, 0.0, 0.0]);
        assert!(srf_of_recipe(&trimmed, "T", "d")
            .unwrap_err()
            .contains("trimmed"));
        let square = json!({"kind": "planar_face", "loops": [[{"ctype": "polyline",
            "points": [[0, 0, 0], [2, 0, 0], [2, 2, 0], [0, 2, 0], [0, 0, 0]]}]]});
        assert_eq!(
            srf_of_recipe(&square, "T", "e").unwrap().ders(1.0, 1.0)[0],
            [2.0, 2.0, 0.0]
        );
        let dart = json!({"kind": "planar_face", "loops": [[{"ctype": "polyline",
            "points": [[0, 0, 0], [2, 0, 0], [0.5, 0.5, 0], [0, 2, 0], [0, 0, 0]]}]]});
        assert!(srf_of_recipe(&dart, "T", "f")
            .unwrap_err()
            .contains("non-convex"));
        let disc = json!({"kind": "planar_face", "loops": [[{"ctype": "circle",
            "center": [0, 0, 0], "normal": [0, 0, 1], "radius": 1}]]});
        assert!(srf_of_recipe(&disc, "T", "g")
            .unwrap_err()
            .contains("not implemented yet"));
    }
}
