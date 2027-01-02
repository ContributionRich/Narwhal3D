//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! SubD -> exact NURBS B-rep (S7): the bicubic patches of
//! [`narwhal_subd_core::to_nurbs`] joined into one OCCT shape that carries a
//! `subd_to_nurbs` recipe.
//!
//! * **Shared edges, T-junctions split.** Packed regions and n-gon child quads
//!   meet in T-junctions (a region side may span several sides of its
//!   neighbours). Every patch side is therefore cut at every patch corner or
//!   boundary cell corner that lies on it (OURS: dyadic parameters `k / 4` are
//!   tested, enough for cage-level regions and n-gon children whose cells are
//!   half a cage edge). Each piece is cut out of the side's cubic B-spline by
//!   exact knot insertion (Boehm), so it is the same curve, not a fit, and the
//!   two faces on a piece reference ONE shared edge.
//! * **Surfaces stay B-splines.** Analytic recognition is switched off: each
//!   face is the patch exactly as S6 produced it (degree 3 x 3).
//! * **Airtightness is measured** (`inspect_brep`), never assumed; a closed
//!   cage whose result does not measure airtight is refused by name.
//! * **Per-face tags** ([`EXACT_TAG`] or `subd_ev_patch_approx` with its
//!   measured deviation) are matched to OCCT faces by evaluating each face, and
//!   are written into STEP as the `ADVANCED_FACE` names (matched by the
//!   surface's control points, not by file order).

use std::collections::HashMap;
use std::ffi::c_void;

use base64::Engine as _;
use narwhal_subd_core::{
    eval_patch, to_nurbs, Cage, EvProcess, NurbsConversion, NurbsPatch, ToNurbsOptions,
    EV_PATCH_APPROX,
};
use serde_json::{json, Map, Value};

use crate::recipe::{refuse, Refusal, Replay};
use crate::NarwhalBrepInspectionV1;

extern "C" {
    fn narwhal_occt_adapter_replay_bytes(
        context: *mut c_void,
        input: *const u8,
        length: usize,
    ) -> i32;
}

/// The recipe kind.
pub const RECIPE_KIND: &str = "subd_to_nurbs";
/// The recipe version this module writes and replays.
pub const RECIPE_VERSION: i64 = 1;
/// The tag of a face that equals the SubD limit surface exactly.
pub const EXACT_TAG: &str = "exact";
/// Sewing tolerance. Shared edges are literally shared, so sewing merges nothing real.
const SEW_TOLERANCE: f64 = 1e-7;
/// Below zero: `recognise_analytic` never replaces a patch by an analytic surface.
const NO_RECOGNITION: f64 = -1.0;
/// Junction parameters tested on every patch side: multiples of `1 / SPLIT_STEPS`.
const SPLIT_STEPS: u32 = 4;

type P3 = [f64; 3];

/// One OCCT face's provenance.
#[derive(Clone, Debug, PartialEq)]
pub struct FaceTag {
    /// Index into the conversion's patches.
    pub patch: usize,
    /// [`EXACT_TAG`] or [`EV_PATCH_APPROX`].
    pub tag: &'static str,
    /// Measured (sampled) deviation from the limit surface; 0 when exact.
    pub max_deviation: f64,
}

/// A SubD converted to an OCCT B-rep.
#[derive(Clone, Debug)]
pub struct SubdNurbs {
    /// Exact BinTools bytes.
    pub bytes: Vec<u8>,
    /// MEASURED by `inspect_brep` (valid and airtight).
    pub airtight: bool,
    /// The cage has no boundary edge.
    pub closed_cage: bool,
    /// Per OCCT face, in the shape's face order.
    pub faces: Vec<FaceTag>,
    pub levels: u32,
    pub max_ev_deviation: f64,
    /// The `subd_to_nurbs` recipe that rebuilds `bytes`.
    pub recipe: Value,
    /// Pole centroid per patch (STEP face matching).
    centroids: Vec<P3>,
}

impl SubdNurbs {
    /// A one-line description naming every approximation.
    pub fn describe(&self) -> String {
        let approx = self.faces.iter().filter(|f| f.tag != EXACT_TAG).count();
        let exact = self.faces.len() - approx;
        let shape = if self.airtight {
            "airtight solid"
        } else {
            "open surface"
        };
        let mut text = format!(
            "SubD to NURBS: {} B-spline faces (degree 3), {shape}; {exact} {EXACT_TAG}",
            self.faces.len()
        );
        if approx > 0 {
            text.push_str(&format!(
                ", {approx} {EV_PATCH_APPROX} (largest measured deviation {:.3e} at {} extra levels)",
                self.max_ev_deviation, self.levels
            ));
        }
        text
    }

    /// STEP in `unit` with every `ADVANCED_FACE` named by its tag.
    pub fn export_step(&self, unit: &str) -> Result<Vec<u8>, Refusal> {
        let raw = crate::step::export_step(&self.bytes, unit).map_err(|code| Refusal {
            code,
            detail: "STEP export of the SubD B-rep failed".into(),
        })?;
        let text = String::from_utf8(raw).map_err(|_| refuse("STEP export is not UTF-8"))?;
        name_step_faces(&text, &self.centroids, &self.faces).map(String::into_bytes)
    }
}

/// Converts `cage` and builds the B-rep.
pub fn subd_to_brep(cage: &Cage, options: &ToNurbsOptions) -> Result<SubdNurbs, Refusal> {
    let conversion =
        to_nurbs(cage, options).map_err(|e| refuse(format!("SubD to NURBS refused: {e}")))?;
    let closed_cage = cage
        .edge_ids()
        .all(|e| matches!(cage.is_boundary(e), Ok(false)));
    let data = brep_data(&conversion)?;
    let json = serde_json::to_vec(&data).map_err(|e| refuse(format!("brep data: {e}")))?;
    let built = crate::recipe_bevels::shape_from_brep_data(&json, SEW_TOLERANCE, NO_RECOGNITION)?;
    let facts = inspect(&built.bytes)?;
    let airtight = facts.valid == 1 && facts.airtight == 1;
    if closed_cage && !airtight {
        return Err(refuse(format!(
            "SubD to NURBS: the joined patches of a closed cage measured NOT airtight ({} faces, valid {}); refused rather than handed on as a solid",
            facts.face_count, facts.valid
        )));
    }
    if facts.bspline_faces != facts.face_count {
        return Err(refuse(format!(
            "SubD to NURBS: {} of {} faces are not B-splines; refused",
            facts.face_count - facts.bspline_faces,
            facts.face_count
        )));
    }
    let faces = tag_faces(&built.bytes, &conversion)?;
    Ok(SubdNurbs {
        bytes: built.bytes,
        airtight,
        closed_cage,
        faces,
        levels: conversion.levels,
        max_ev_deviation: conversion.max_ev_deviation,
        recipe: recipe(cage, options)?,
        centroids: conversion.patches.iter().map(pole_centroid).collect(),
    })
}

/// The `subd_to_nurbs` recipe of a conversion.
pub fn recipe(cage: &Cage, options: &ToNurbsOptions) -> Result<Value, Refusal> {
    let record = cage
        .encode()
        .map_err(|e| refuse(format!("the SubD cage cannot be recorded: {e}")))?;
    Ok(json!({
        "kind": RECIPE_KIND,
        "version": RECIPE_VERSION,
        "cage": base64::engine::general_purpose::STANDARD.encode(record),
        "packed": options.packed,
        "ev_process": options.ev_process.name(),
        "tolerance": options.tolerance,
        "max_levels": options.max_levels,
    }))
}

fn ev_process(name: &str) -> Option<EvProcess> {
    [
        EvProcess::None,
        EvProcess::LocalG1,
        EvProcess::LocalG1x,
        EvProcess::LocalG1xx,
        EvProcess::LocalG2,
    ]
    .into_iter()
    .find(|p| p.name() == name)
}

/// Decodes a `subd_to_nurbs` recipe to its cage and options.
pub fn parse_recipe(recipe: &Map<String, Value>) -> Result<(Cage, ToNurbsOptions), Refusal> {
    let kind = RECIPE_KIND;
    let field = |key: &str| {
        recipe
            .get(key)
            .ok_or_else(|| refuse(format!("the {kind:?} recipe is missing '{key}'")))
    };
    let version = field("version")?.as_i64();
    if version != Some(RECIPE_VERSION) {
        return Err(refuse(format!(
            "the {kind:?} recipe version {version:?} is not supported (this build replays version {RECIPE_VERSION})"
        )));
    }
    let text = field("cage")?
        .as_str()
        .ok_or_else(|| refuse(format!("the {kind:?} recipe's 'cage' must be a string")))?;
    let record = base64::engine::general_purpose::STANDARD
        .decode(text)
        .map_err(|e| refuse(format!("the {kind:?} recipe's 'cage' is not base64: {e}")))?;
    let cage = Cage::decode(&record)
        .map_err(|e| refuse(format!("the {kind:?} recipe's cage record is refused: {e}")))?;
    let name = field("ev_process")?.as_str().unwrap_or_default();
    let ev_process = ev_process(name).ok_or_else(|| {
        refuse(format!(
            "the {kind:?} recipe's ev_process {name:?} is unknown"
        ))
    })?;
    let max_levels = field("max_levels")?
        .as_u64()
        .and_then(|l| u32::try_from(l).ok())
        .filter(|l| *l <= 8)
        .ok_or_else(|| refuse(format!("the {kind:?} recipe's max_levels must be 0..=8")))?;
    Ok((
        cage,
        ToNurbsOptions {
            packed: crate::recipe_profiles::truthy(recipe.get("packed"), false),
            ev_process,
            tolerance: field("tolerance")?.as_f64().unwrap_or(f64::NAN),
            max_levels,
        },
    ))
}

/// Recipe dispatch: true when `kind` is ours (the result is pushed on the stack).
pub(crate) fn eval_subd_kind(
    replay: &Replay,
    kind: &str,
    recipe: &Map<String, Value>,
) -> Result<bool, Refusal> {
    if kind != RECIPE_KIND {
        return Ok(false);
    }
    let (cage, options) = parse_recipe(recipe)?;
    let built = subd_to_brep(&cage, &options)?;
    let status = unsafe {
        narwhal_occt_adapter_replay_bytes(replay.context(), built.bytes.as_ptr(), built.bytes.len())
    };
    replay.check(status, kind)?;
    Ok(true)
}

// ------------------------------------------------------------------ curves

/// A clamped cubic B-spline curve with full knots (end multiplicity 4).
#[derive(Clone, Debug)]
struct Curve {
    knots: Vec<f64>,
    poles: Vec<P3>,
}

fn span(knots: &[f64], n: usize, t: f64) -> usize {
    let mut s = 3;
    while s + 1 < n && knots[s + 1] <= t {
        s += 1;
    }
    s
}

impl Curve {
    fn end(&self) -> f64 {
        self.knots[self.knots.len() - 1]
    }

    /// de Boor evaluation.
    fn eval(&self, t: f64) -> P3 {
        let k = span(&self.knots, self.poles.len(), t);
        let mut d: Vec<P3> = (0..4).map(|j| self.poles[k - 3 + j]).collect();
        for r in 1..4 {
            for j in (r..4).rev() {
                let i = k - 3 + j;
                let den = self.knots[i + 4 - r] - self.knots[i];
                let a = if den == 0.0 {
                    0.0
                } else {
                    (t - self.knots[i]) / den
                };
                let (p0, p1) = (d[j - 1], d[j]);
                d[j] = [0, 1, 2].map(|c| (1.0 - a) * p0[c] + a * p1[c]);
            }
        }
        d[3]
    }

    /// Boehm insertion of interior `t` until it has multiplicity 3.
    fn saturate(&mut self, t: f64) {
        loop {
            let s = self.knots.iter().filter(|k| **k == t).count();
            if s >= 3 {
                return;
            }
            let n = self.poles.len();
            let k = span(&self.knots, n, t);
            let mut q = Vec::with_capacity(n + 1);
            for j in 0..=n {
                if j + 3 <= k {
                    q.push(self.poles[j]);
                } else if j + s > k {
                    q.push(self.poles[j - 1]);
                } else {
                    let a = (t - self.knots[j]) / (self.knots[j + 3] - self.knots[j]);
                    let (p0, p1) = (self.poles[j - 1], self.poles[j]);
                    q.push([0, 1, 2].map(|c| (1.0 - a) * p0[c] + a * p1[c]));
                }
            }
            self.knots.insert(k + 1, t);
            self.poles = q;
        }
    }

    /// The exact piece over `[a, b]`, both saturated or curve ends.
    fn piece(&self, a: f64, b: f64) -> Curve {
        let last_a = self.knots.iter().rposition(|k| *k == a).expect("knot a");
        let first_b = self.knots.iter().position(|k| *k == b).expect("knot b");
        let poles = self.poles[last_a - 3..first_b].to_vec();
        let mut knots = vec![a; 4];
        knots.extend(self.knots.iter().copied().filter(|k| *k > a && *k < b));
        knots.extend([b; 4]);
        debug_assert_eq!(knots.len(), poles.len() + 4);
        Curve { knots, poles }
    }
}

/// Side `s` of a patch in increasing parameter: 0 v=0, 1 u=U, 2 v=V, 3 u=0.
fn side(p: &NurbsPatch, s: usize) -> Curve {
    let [cu, cv] = p.count;
    let poles = match s {
        0 => (0..cu).map(|i| p.control[i]).collect(),
        1 => (0..cv).map(|j| p.control[j * cu + cu - 1]).collect(),
        2 => (0..cu).map(|i| p.control[(cv - 1) * cu + i]).collect(),
        _ => (0..cv).map(|j| p.control[j * cu]).collect(),
    };
    Curve {
        knots: p.knots[s % 2].clone(),
        poles,
    }
}

fn dist(a: P3, b: P3) -> f64 {
    let d = [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
}

fn centroid(points: &[P3]) -> P3 {
    let n = points.len() as f64;
    let mut c = [0.0; 3];
    for q in points {
        for k in 0..3 {
            c[k] += q[k] / n;
        }
    }
    c
}

fn pole_centroid(p: &NurbsPatch) -> P3 {
    centroid(&p.control)
}

// ------------------------------------------------------------------ brep data

struct Edge {
    a: usize,
    b: usize,
    mid: P3,
    curve: Curve,
}

/// rhino3dm flat knots (end multiplicity 3).
fn flat_knots(knots: &[f64]) -> Vec<f64> {
    knots[1..knots.len() - 1].to_vec()
}

fn find_node(nodes: &mut Vec<P3>, p: P3, tol: f64, add: bool) -> Option<usize> {
    if let Some(i) = nodes.iter().position(|q| dist(*q, p) <= tol) {
        return Some(i);
    }
    add.then(|| {
        nodes.push(p);
        nodes.len() - 1
    })
}

/// `bridge.brep_data`-shaped edges and faces for the patches.
fn brep_data(c: &NurbsConversion) -> Result<Value, Refusal> {
    brep_data_split(c, SPLIT_STEPS)
}

fn brep_data_split(c: &NurbsConversion, split_steps: u32) -> Result<Value, Refusal> {
    let mut lo = [f64::INFINITY; 3];
    let mut hi = [f64::NEG_INFINITY; 3];
    for p in c.patches.iter().flat_map(|p| &p.control) {
        for k in 0..3 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    let tol = 1e-9 * dist(lo, hi).max(1.0);
    // Junction candidates: every patch corner and boundary cell corner.
    let mut nodes: Vec<P3> = Vec::new();
    for p in &c.patches {
        for s in 0..4 {
            let curve = side(p, s);
            for t in 0..=curve.end() as u32 {
                find_node(&mut nodes, curve.eval(f64::from(t)), tol, true);
            }
        }
    }
    let mut edges: Vec<Edge> = Vec::new();
    let mut faces = Vec::new();
    for (pi, p) in c.patches.iter().enumerate() {
        let mut trims = Vec::new();
        for s in 0..4 {
            let mut curve = side(p, s);
            let end = curve.end();
            let steps = (end * f64::from(split_steps)).round() as u32;
            let mut cuts = vec![0.0];
            for k in 1..steps {
                let t = f64::from(k) / f64::from(split_steps);
                if find_node(&mut nodes, curve.eval(t), tol, false).is_some() {
                    cuts.push(t);
                }
            }
            cuts.push(end);
            for &t in &cuts[1..cuts.len() - 1] {
                curve.saturate(t);
            }
            let mut pieces = Vec::new();
            for w in cuts.windows(2) {
                let piece = curve.piece(w[0], w[1]);
                let first = piece.poles[0];
                let last = piece.poles[piece.poles.len() - 1];
                let (Some(a), Some(b)) = (
                    find_node(&mut nodes, first, tol, true),
                    find_node(&mut nodes, last, tol, true),
                ) else {
                    unreachable!("nodes are added on demand");
                };
                if a == b {
                    return Err(refuse(format!(
                        "SubD to NURBS: patch {pi} side {s} has a piece that closes on itself; refused"
                    )));
                }
                let mid = piece.eval(0.5 * (w[0] + w[1]));
                let found = edges.iter().position(|e| {
                    ((e.a == a && e.b == b) || (e.a == b && e.b == a)) && dist(e.mid, mid) <= tol
                });
                let index = found.unwrap_or_else(|| {
                    edges.push(Edge {
                        a,
                        b,
                        mid,
                        curve: piece,
                    });
                    edges.len() - 1
                });
                // Sides 2 and 3 run backwards around the face.
                let start = if s < 2 { a } else { b };
                pieces.push(json!([index, edges[index].a != start]));
            }
            if s >= 2 {
                pieces.reverse();
            }
            trims.extend(pieces);
        }
        let [cu, cv] = p.count;
        let rows: Vec<Value> = (0..cu)
            .map(|i| json!((0..cv).map(|j| p.control[j * cu + i]).collect::<Vec<_>>()))
            .collect();
        faces.push(json!({
            "surface": {
                "poles": rows,
                "weights": vec![vec![1.0; cv]; cu],
                "knots_u": flat_knots(&p.knots[0]),
                "knots_v": flat_knots(&p.knots[1]),
                "degree_u": 3,
                "degree_v": 3,
            },
            "loops": [{"outer": true, "trims": trims}],
            "reversed": false,
        }));
    }
    let edges: Vec<Value> = edges
        .iter()
        .map(|e| {
            json!({
                "poles": e.curve.poles,
                "weights": vec![1.0; e.curve.poles.len()],
                "knots": flat_knots(&e.curve.knots),
                "degree": 3,
            })
        })
        .collect();
    Ok(json!({"edges": edges, "faces": faces}))
}

// ------------------------------------------------------------------ inspection

pub(crate) fn inspect(bytes: &[u8]) -> Result<NarwhalBrepInspectionV1, Refusal> {
    let mut facts = NarwhalBrepInspectionV1::default();
    let status = unsafe {
        crate::narwhal_geometry_core_inspect_brep(bytes.as_ptr(), bytes.len(), &mut facts)
    };
    if status != 0 {
        return Err(Refusal {
            code: i64::from(status),
            detail: "the SubD B-rep could not be inspected".into(),
        });
    }
    Ok(facts)
}

/// Two-pass probe call into a vector of doubles.
fn probe(call: impl Fn(*mut f64, usize) -> i64, what: &str) -> Result<Vec<f64>, Refusal> {
    let n = call(std::ptr::null_mut(), 0);
    if n < 0 {
        return Err(Refusal {
            code: n,
            detail: format!("{what} of the SubD B-rep failed"),
        });
    }
    let mut out = vec![0.0; n as usize];
    let m = call(out.as_mut_ptr(), out.len());
    if m < 0 {
        return Err(Refusal {
            code: m,
            detail: format!("{what} of the SubD B-rep failed"),
        });
    }
    Ok(out)
}

/// Per unique face `[type, u0, u1, v0, v1, du, dv, ...]` (16 doubles each).
pub(crate) fn face_facts(bytes: &[u8]) -> Result<Vec<[f64; 16]>, Refusal> {
    let out = probe(
        |out, cap| unsafe {
            crate::shape_probes::narwhal_geometry_core_probe_face_facts_v1(
                bytes.as_ptr(),
                bytes.len(),
                out,
                cap,
            )
        },
        "face facts",
    )?;
    Ok(out
        .chunks_exact(16)
        .map(|c| c.try_into().expect("16 doubles"))
        .collect())
}

/// Face `index` (0-based) at `uv`: `[point, normal, D1U, ...]` (14 doubles each).
pub(crate) fn face_eval(
    bytes: &[u8],
    index: usize,
    uv: &[[f64; 2]],
) -> Result<Vec<[f64; 14]>, Refusal> {
    let flat: Vec<f64> = uv.iter().flatten().copied().collect();
    let face = u32::try_from(index + 1).map_err(|_| refuse("face index out of range"))?;
    let out = probe(
        |out, cap| unsafe {
            crate::shape_probes::narwhal_geometry_core_probe_face_eval_v1(
                bytes.as_ptr(),
                bytes.len(),
                face,
                flat.as_ptr(),
                uv.len(),
                out,
                cap,
            )
        },
        "face evaluation",
    )?;
    Ok(out
        .chunks_exact(14)
        .map(|c| c.try_into().expect("14 doubles"))
        .collect())
}

/// Matches every OCCT face to the patch it was built on (face centre vs patch centre).
fn tag_faces(bytes: &[u8], c: &NurbsConversion) -> Result<Vec<FaceTag>, Refusal> {
    let facts = face_facts(bytes)?;
    if facts.len() != c.patches.len() {
        return Err(refuse(format!(
            "SubD to NURBS: {} faces were built from {} patches; refused rather than mis-tagged",
            facts.len(),
            c.patches.len()
        )));
    }
    let mut used = vec![false; c.patches.len()];
    let mut tags = Vec::with_capacity(facts.len());
    for (fi, f) in facts.iter().enumerate() {
        if f[5] != 3.0 || f[6] != 3.0 {
            return Err(refuse(format!(
                "SubD to NURBS: face {fi} is degree {} x {}, not 3 x 3",
                f[5], f[6]
            )));
        }
        let (u, v) = (0.5 * (f[1] + f[2]), 0.5 * (f[3] + f[4]));
        let at = face_eval(bytes, fi, &[[u, v]])?[0];
        let best = c
            .patches
            .iter()
            .enumerate()
            .filter(|(i, _)| !used[*i])
            .map(|(i, p)| (i, dist(eval_patch(p, u, v), [at[0], at[1], at[2]])))
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .filter(|(_, d)| *d <= 1e-7);
        let Some((pi, _)) = best else {
            return Err(refuse(format!(
                "SubD to NURBS: face {fi} matches no patch; refused rather than mis-tagged"
            )));
        };
        used[pi] = true;
        let p = &c.patches[pi];
        tags.push(FaceTag {
            patch: pi,
            tag: if p.exact { EXACT_TAG } else { EV_PATCH_APPROX },
            max_deviation: p.max_deviation,
        });
    }
    Ok(tags)
}

// ------------------------------------------------------------------ STEP names

fn refs(text: &str) -> Vec<usize> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find('#') {
        let digits: String = rest[at + 1..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        if let Ok(n) = digits.parse() {
            out.push(n);
        }
        rest = &rest[at + 1 + digits.len()..];
    }
    out
}

/// Renames every `ADVANCED_FACE` by the tag of the patch whose pole centroid its
/// `B_SPLINE_SURFACE_WITH_KNOTS` has.
fn name_step_faces(text: &str, centroids: &[P3], tags: &[FaceTag]) -> Result<String, Refusal> {
    let data = text
        .find("DATA;")
        .ok_or_else(|| refuse("STEP export has no DATA section"))?;
    let mut entities = HashMap::new();
    for raw in text[data + 5..].split(';') {
        let e = raw.trim();
        if let Some((id, body)) = e.strip_prefix('#').and_then(|r| r.split_once('=')) {
            if let Ok(id) = id.trim().parse::<usize>() {
                entities.insert(id, body.split_whitespace().collect::<String>());
            }
        }
    }
    let point = |id: usize| -> Option<P3> {
        let inner = entities.get(&id)?.strip_prefix("CARTESIAN_POINT(")?;
        let open = inner.find('(')?;
        let close = inner[open..].find(')')? + open;
        let v: Vec<f64> = inner[open + 1..close]
            .split(',')
            .filter_map(|s| s.trim().parse().ok())
            .collect();
        (v.len() == 3).then(|| [v[0], v[1], v[2]])
    };
    let mut out = String::with_capacity(text.len() + 32 * tags.len());
    let mut used = vec![false; tags.len()];
    let mut rest = text;
    const HEAD: &str = "ADVANCED_FACE('";
    while let Some(at) = rest.find(HEAD) {
        let head = at + HEAD.len();
        let close = rest[head..]
            .find('\'')
            .ok_or_else(|| refuse("malformed ADVANCED_FACE"))?
            + head;
        let end = rest[close..].find(';').map_or(rest.len(), |e| e + close);
        // The face surface is the last reference before the sense flag.
        let surface = *refs(&rest[close..end])
            .last()
            .ok_or_else(|| refuse("ADVANCED_FACE without a surface"))?;
        let body = entities
            .get(&surface)
            .filter(|s| s.starts_with("B_SPLINE_SURFACE_WITH_KNOTS("))
            .ok_or_else(|| refuse("a SubD STEP face is not a B_SPLINE_SURFACE_WITH_KNOTS"))?;
        let grid = body
            .find("((")
            .ok_or_else(|| refuse("surface without poles"))?;
        let grid_end = body[grid..].find("))").map_or(body.len(), |e| e + grid);
        let poles: Vec<P3> = refs(&body[grid..grid_end])
            .into_iter()
            .filter_map(point)
            .collect();
        if poles.is_empty() {
            return Err(refuse("a SubD STEP surface has no readable poles"));
        }
        let c = centroid(&poles);
        let (ti, d) = tags
            .iter()
            .enumerate()
            .filter(|(i, _)| !used[*i])
            .map(|(i, t)| (i, dist(centroids[t.patch], c)))
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .ok_or_else(|| refuse("STEP holds more faces than the SubD B-rep"))?;
        if d > 1e-6 {
            return Err(refuse("a SubD STEP face matches no patch"));
        }
        used[ti] = true;
        out.push_str(&rest[..head]);
        out.push_str(tags[ti].tag);
        rest = &rest[close..];
    }
    out.push_str(rest);
    if used.iter().any(|u| !u) {
        return Err(refuse("STEP holds fewer faces than the SubD B-rep"));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use narwhal_subd_core::{limit_points, subdivide_levels};

    fn fixture(name: &str) -> Cage {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../subd_core/tests/fixtures/limit")
            .join(name);
        let text = std::fs::read_to_string(path).expect("fixture");
        let (mut points, mut faces, mut creases, mut pins) = (vec![], vec![], vec![], vec![]);
        for line in text.lines() {
            let w: Vec<&str> = line.split_whitespace().collect();
            let num = |i: usize| w[i].parse::<usize>().unwrap();
            match w.first() {
                Some(&"v") => points.push([1, 2, 3].map(|i| w[i].parse::<f64>().unwrap())),
                Some(&"f") => faces.push((2..w.len()).map(num).collect::<Vec<_>>()),
                Some(&"c") => creases.push((num(1), num(2))),
                Some(&"p") => pins.push(num(1)),
                _ => {}
            }
        }
        let mut cage = Cage::from_faces(&points, &faces).expect("fixture cage");
        let ids: Vec<_> = cage.vertex_ids().collect();
        for (a, b) in creases {
            let e = cage.edge_between(ids[a], ids[b]).expect("edge");
            cage.set_edge_crease(e, true).unwrap();
        }
        for p in pins {
            cage.set_corner(ids[p], true).unwrap();
        }
        cage
    }

    /// Outward-wound cube, vertex `i` at its bits, scaled to `size`.
    fn cube(size: f64) -> Cage {
        let points: Vec<P3> = (0..8)
            .map(|i| [i & 1, (i >> 1) & 1, (i >> 2) & 1].map(|b| size * f64::from(b)))
            .collect();
        let faces = [
            [0, 2, 3, 1],
            [4, 5, 7, 6],
            [0, 1, 5, 4],
            [2, 6, 7, 3],
            [0, 4, 6, 2],
            [1, 3, 7, 5],
        ];
        Cage::from_faces(&points, &faces).expect("cube")
    }

    fn opts(packed: bool) -> ToNurbsOptions {
        ToNurbsOptions {
            packed,
            ..ToNurbsOptions::default()
        }
    }

    fn volume(bytes: &[u8]) -> f64 {
        let mut out = [0.0; 5];
        let status = unsafe {
            crate::narwhal_geometry_core_volume_properties_v1(
                bytes.as_ptr(),
                bytes.len(),
                1e-9,
                1,
                out.as_mut_ptr(),
            )
        };
        assert_eq!(status, 0);
        out[0]
    }

    /// Volume of the level-`levels` cage with every vertex on the limit.
    fn limit_mesh_volume(cage: &Cage, levels: u32) -> f64 {
        let fine = subdivide_levels(cage, levels).expect("subdivide");
        let at: HashMap<_, _> = limit_points(&fine)
            .expect("limit")
            .into_iter()
            .map(|l| (l.vertex, l.point))
            .collect();
        let mut v = 0.0;
        for f in fine.face_ids() {
            let p: Vec<P3> = fine
                .face_vertices(f)
                .unwrap()
                .iter()
                .map(|i| at[i])
                .collect();
            for k in 1..p.len() - 1 {
                let (a, b, c) = (p[0], p[k], p[k + 1]);
                v += (a[0] * (b[1] * c[2] - b[2] * c[1]) - a[1] * (b[0] * c[2] - b[2] * c[0])
                    + a[2] * (b[0] * c[1] - b[1] * c[0]))
                    / 6.0;
            }
        }
        v
    }

    /// Normal jumps (degrees) where two faces meet: `(smallest on a crease, largest
    /// elsewhere, coincident sample pairs)`.
    fn normal_jumps(bytes: &[u8], on_crease: impl Fn(P3) -> bool) -> (f64, f64, usize) {
        let mut samples: Vec<(usize, P3, P3)> = Vec::new();
        for (fi, f) in face_facts(bytes).unwrap().iter().enumerate() {
            let mut uv = Vec::new();
            for k in 1..8 {
                let s = f64::from(k) / 8.0;
                let (u, v) = (f[1] + s * (f[2] - f[1]), f[3] + s * (f[4] - f[3]));
                uv.extend([[u, f[3]], [u, f[4]], [f[1], v], [f[2], v]]);
            }
            for e in face_eval(bytes, fi, &uv).unwrap() {
                samples.push((fi, [e[0], e[1], e[2]], [e[3], e[4], e[5]]));
            }
        }
        let (mut crease, mut smooth, mut pairs) = (f64::INFINITY, 0.0f64, 0);
        for (i, a) in samples.iter().enumerate() {
            for b in &samples[i + 1..] {
                if a.0 != b.0 && dist(a.1, b.1) < 1e-7 {
                    let dot = a.2[0] * b.2[0] + a.2[1] * b.2[1] + a.2[2] * b.2[2];
                    let angle = dot.abs().min(1.0).dacos().to_degrees();
                    pairs += 1;
                    if on_crease(a.1) {
                        crease = crease.min(angle);
                    } else {
                        smooth = smooth.max(angle);
                    }
                }
            }
        }
        (crease, smooth, pairs)
    }

    use narwhal_detmath::DetMath;

    /// G-SD3: a smooth cube (8 valence-3 EVs) is an airtight all-B-spline solid.
    #[test]
    fn smooth_cube_is_an_airtight_bspline_solid() {
        let cage = cube(2.0);
        let built = subd_to_brep(&cage, &opts(false)).expect("cube converts");
        let facts = inspect(&built.bytes).unwrap();
        assert!(built.airtight && facts.airtight == 1 && facts.valid == 1);
        assert_eq!(facts.face_count, 6);
        assert_eq!(facts.bspline_faces, 6);
        assert_eq!(facts.plane_faces, 0);
        assert!(built.max_ev_deviation > 0.0 && built.max_ev_deviation <= 1e-3);
        assert!(built.faces.iter().all(|f| f.tag == EV_PATCH_APPROX));
        let text = built.describe();
        assert!(
            text.contains("airtight solid") && text.contains("6 subd_ev_patch_approx"),
            "{text}"
        );
        // Against the limit mesh (level 6) the B-rep volume agrees to its sampling error.
        let (exact, mesh) = (volume(&built.bytes), limit_mesh_volume(&cage, 6));
        assert!(
            (exact - mesh).abs() / mesh < 2e-3,
            "volume {exact} vs limit mesh {mesh}"
        );
        let step = String::from_utf8(built.export_step("MM").unwrap()).unwrap();
        assert!(step.contains("B_SPLINE_SURFACE_WITH_KNOTS"));
        assert!(!step.contains("PLANE("));
        assert_eq!(
            step.matches("ADVANCED_FACE('subd_ev_patch_approx'").count(),
            6
        );
    }

    /// A creased box is exact everywhere, tagged exact, packed one face per side,
    /// and stays B-spline (its sides are flat: recognition is off).
    #[test]
    fn creased_box_is_exact_and_packs_per_side() {
        let cage = fixture("box_crease_2x2x2.txt");
        for (packed, faces) in [(true, 6), (false, 24)] {
            let built = subd_to_brep(&cage, &opts(packed)).expect("creased box");
            let facts = inspect(&built.bytes).unwrap();
            assert!(built.airtight);
            assert_eq!(facts.face_count, faces);
            assert_eq!(facts.bspline_faces, faces);
            assert!(built
                .faces
                .iter()
                .all(|f| f.tag == EXACT_TAG && f.max_deviation == 0.0));
            assert_eq!(built.max_ev_deviation, 0.0);
            assert!(!built.describe().contains(EV_PATCH_APPROX));
            let step = String::from_utf8(built.export_step("MM").unwrap()).unwrap();
            assert_eq!(
                step.matches("ADVANCED_FACE('exact'").count(),
                faces as usize
            );
        }
    }

    /// n-gon faces meet quads in T-junctions (child quads span half a cage edge):
    /// the split sides still close airtight, and per-face tags mix.
    #[test]
    fn t_junctions_of_ngon_children_close_airtight() {
        let cage = fixture("pentagon_prism.txt");
        for packed in [false, true] {
            let built = subd_to_brep(&cage, &opts(packed)).expect("pentagon prism");
            let facts = inspect(&built.bytes).unwrap();
            assert!(built.airtight, "packed {packed}");
            assert_eq!(facts.bspline_faces, facts.face_count);
            assert_eq!(built.faces.len() as u64, facts.face_count);
            let step = String::from_utf8(built.export_step("MM").unwrap()).unwrap();
            let named = step.matches("ADVANCED_FACE('exact'").count()
                + step.matches("ADVANCED_FACE('subd_ev_patch_approx'").count();
            assert_eq!(named as u64, facts.face_count);
            for tag in [EXACT_TAG, EV_PATCH_APPROX] {
                let want = built.faces.iter().filter(|f| f.tag == tag).count();
                assert_eq!(
                    step.matches(&format!("ADVANCED_FACE('{tag}'")).count(),
                    want
                );
            }
        }
    }

    /// The brep data is conforming before any sewing: every loop is a closed chain
    /// and, on a closed cage, every edge piece is used by exactly two faces in
    /// opposite directions -- including across the n-gon T-junctions.
    #[test]
    fn brep_data_shares_every_edge_once_each_way() {
        for (name, packed) in [("pentagon_prism.txt", false), ("box_3x2x4.txt", true)] {
            let c = to_nurbs(&fixture(name), &opts(packed)).unwrap();
            let data = brep_data(&c).unwrap();
            let edges = data["edges"].as_array().unwrap();
            let end = |e: usize, last: bool| -> P3 {
                let poles = edges[e]["poles"].as_array().unwrap();
                let p = if last {
                    &poles[poles.len() - 1]
                } else {
                    &poles[0]
                };
                [0, 1, 2].map(|k| p[k].as_f64().unwrap())
            };
            let mut uses = vec![[0usize; 2]; edges.len()];
            for face in data["faces"].as_array().unwrap() {
                let trims = face["loops"][0]["trims"].as_array().unwrap();
                let t: Vec<(usize, bool)> = trims
                    .iter()
                    .map(|t| (t[0].as_u64().unwrap() as usize, t[1].as_bool().unwrap()))
                    .collect();
                for (i, &(e, rev)) in t.iter().enumerate() {
                    uses[e][usize::from(rev)] += 1;
                    let (n, nrev) = t[(i + 1) % t.len()];
                    assert!(
                        dist(end(e, !rev), end(n, nrev)) < 1e-12,
                        "{name}: loop breaks"
                    );
                }
            }
            assert!(uses.iter().all(|u| *u == [1, 1]), "{name}: {uses:?}");
        }
    }

    /// G-SD4: creased edges are G0 (a real normal jump), uncreased edges G1.
    #[test]
    fn creases_are_g0_and_smooth_edges_g1() {
        let creased = subd_to_brep(&fixture("box_crease_2x2x2.txt"), &opts(false)).unwrap();
        let cage = fixture("box_crease_2x2x2.txt");
        let points: Vec<P3> = cage.vertex_ids().map(|v| cage.point(v).unwrap()).collect();
        let lo = [0, 1, 2].map(|k| points.iter().map(|p| p[k]).fold(f64::INFINITY, f64::min));
        let hi = [0, 1, 2].map(|k| {
            points
                .iter()
                .map(|p| p[k])
                .fold(f64::NEG_INFINITY, f64::max)
        });
        let extreme = |p: P3, k: usize| (p[k] - lo[k]).abs() < 1e-6 || (p[k] - hi[k]).abs() < 1e-6;
        let box_edge = |p: P3| (0..3).filter(|k| extreme(p, *k)).count() >= 2;
        let (crease, smooth, pairs) = normal_jumps(&creased.bytes, box_edge);
        assert!(pairs > 0);
        assert!(crease > 1.0, "crease jump {crease} deg");
        assert!(smooth < 1e-6, "flat side jump {smooth} deg");
        let cube = subd_to_brep(&cube(2.0), &opts(false)).unwrap();
        let (_, smooth, _) = normal_jumps(&cube.bytes, |_| false);
        assert!(smooth < 1e-3, "smooth cube edge jump {smooth} deg");
    }

    /// The recipe rebuilds the same bytes, and survives a JSON round trip.
    #[test]
    fn recipe_replays_equal() {
        for (cage, packed) in [(fixture("box_crease_2x2x2.txt"), true), (cube(1.0), false)] {
            let built = subd_to_brep(&cage, &opts(packed)).unwrap();
            let json = serde_json::to_vec(&built.recipe).unwrap();
            let replayed = crate::recipe::replay_recipe(&json, 0).expect("replay");
            assert_eq!(replayed, built.bytes, "packed {packed}");
        }
        let packed = subd_to_brep(&fixture("box_crease_2x2x2.txt"), &opts(true)).unwrap();
        let unpacked = subd_to_brep(&fixture("box_crease_2x2x2.txt"), &opts(false)).unwrap();
        assert_ne!(packed.bytes, unpacked.bytes);
    }

    /// Bad recipes and unimplemented options are refused by name.
    #[test]
    fn refusals_are_named() {
        let good = recipe(&cube(1.0), &opts(false)).unwrap();
        let cases = [
            ("version", json!(2), "version"),
            ("cage", json!("!!"), "base64"),
            ("cage", json!("AAAA"), "cage record"),
            ("ev_process", json!("Smooth"), "ev_process"),
            ("ev_process", json!("LocalG2"), "LocalG2"),
            ("max_levels", json!(99), "max_levels"),
            ("extra", json!(1), "unsupported key 'extra'"),
        ];
        for (key, value, says) in cases {
            let mut r = good.clone();
            r[key] = value;
            let err =
                crate::recipe::replay_recipe(&serde_json::to_vec(&r).unwrap(), 0).expect_err(key);
            assert!(err.detail.contains(says), "{key}: {}", err.detail);
        }
    }

    /// An open cage converts to an open, honest surface (not claimed airtight).
    #[test]
    fn open_cage_is_an_open_surface() {
        let points: Vec<P3> = (0..9)
            .map(|i| [f64::from(i % 3), f64::from(i / 3), 0.1 * f64::from(i % 2)])
            .collect();
        let faces = [[0, 1, 4, 3], [1, 2, 5, 4], [3, 4, 7, 6], [4, 5, 8, 7]];
        let cage = Cage::from_faces(&points, &faces).unwrap();
        let built = subd_to_brep(&cage, &opts(false)).expect("sheet");
        assert!(!built.closed_cage && !built.airtight);
        assert!(built.describe().contains("open surface"));
        assert_eq!(built.faces.len(), 4);
    }
}
