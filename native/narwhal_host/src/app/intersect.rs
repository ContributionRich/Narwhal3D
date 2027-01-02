//! `Intersect` (Python IntersectCmd.execute): points and curves where the selected
//! objects meet, every result exact.
//!
//! * curve x curve: pure_core `curvex::curve_curve_hits` (tol 1e-6, depth 40, as
//!   `intersect.curve_curve`), after Python's sampled overlap check (`_detect_overlap`,
//!   120 samples, a run of 3 on the other curve) whose overlap is the exact sub-curve of
//!   the first curve (pure_core `nurbs_trim::trimmed`, `Curve.Trim`);
//! * curve x surface: geometry_core `curve_section_v1` on the surface's exact shape;
//! * surface x surface: geometry_core `shape_section_v1`, its line/arc/nurbs recipes
//!   ordered by pure_core `order_section_edges` and rebuilt EXACTLY as host NurbsCurves
//!   (`bridge.curve_from_recipe`: a line is degree 1, an arc the rational quadratic).
//!
//! The new objects go on the first input's layer, named `Intersect<n>` (Python).

use super::{App, Changed};
use crate::document::{Geometry, NurbsCurve};
use crate::tess::P3;
use narwhal_host_document as hd;
use narwhal_pure_core::surface_intersect_policy as policy;
use serde_json::Value;

/// `intersect._OVERLAP_SAMPLES`.
const OVERLAP_SAMPLES: usize = 120;

fn quiet() -> Changed {
    Changed {
        redraw: true,
        ..Default::default()
    }
}

fn view(c: &NurbsCurve) -> narwhal_pure_core::curvex::NurbsView<'_> {
    narwhal_pure_core::curvex::NurbsView {
        order: c.order,
        knots: &c.knots,
        cvs: &c.cvs,
        rational: c.rational,
    }
}

/// The exact SubCrv span (the documented sub-curve mechanism, subcrv.htm; OURS
/// in applying it to Intersect): project the two picks onto the source
/// (pure_core `nearest::search`), cut the sub-curve with the same exact trim
/// Intersect uses for overlaps (`nurbs_trim::trimmed` -- openNURBS `Curve.Trim`,
/// never a mesh), and reverse it when start is picked after end (the documented
/// direction rule). The source is only READ -- the curve is "temporarily
/// shortened", never modified.
pub(super) fn subcrv_span(source: &NurbsCurve, start: P3, end: P3) -> Result<NurbsCurve, String> {
    use narwhal_pure_core::{nearest, nurbs_trim};
    let n = nearest::Nurbs::new(source.order, &source.knots, &source.cvs, source.rational)
        .ok_or("the source curve is not valid")?;
    let s = nearest::search(&n, start, false);
    let e = nearest::search(&n, end, false);
    let (a, b, reverse) = if s.t <= e.t {
        (s.t, e.t, false)
    } else {
        (e.t, s.t, true)
    };
    let (mut knots, mut cvs) = nurbs_trim::trimmed(
        source.order,
        source.rational,
        &source.knots,
        &source.cvs,
        a,
        b,
    )
    .ok_or("planned interval could not be cut")?;
    if reverse {
        let (rk, rc) = nurbs_trim::reversed(&knots, &cvs);
        knots = rk;
        cvs = rc;
    }
    Ok(NurbsCurve {
        order: source.order,
        knots,
        cvs,
        rational: source.rational,
    })
}

/// Python `_detect_overlap`: `(t0, t1)` on `a` of the longest run (>= 3 samples) of `a`
/// lying within `tol` of `b`.
fn overlap(a: &NurbsCurve, b: &NurbsCurve, tol: f64) -> Option<(f64, f64)> {
    use narwhal_pure_core::nearest::{search, Nurbs};
    let na = Nurbs::new(a.order, &a.knots, &a.cvs, a.rational)?;
    let nb = Nurbs::new(b.order, &b.knots, &b.cvs, b.rational)?;
    let (t0, t1) = na.domain();
    let at = |i: usize| t0 + (t1 - t0) * i as f64 / OVERLAP_SAMPLES as f64;
    let on: Vec<bool> = (0..=OVERLAP_SAMPLES)
        .map(|i| search(&nb, na.point(at(i)), false).distance <= tol)
        .collect();
    let (mut best_i, mut best_len, mut cur_i, mut cur_len) = (0, 0, 0, 0);
    for (i, &flag) in on.iter().enumerate() {
        if flag {
            if cur_len == 0 {
                cur_i = i;
            }
            cur_len += 1;
            if cur_len > best_len {
                (best_len, best_i) = (cur_len, cur_i);
            }
        } else {
            cur_len = 0;
        }
    }
    (best_len >= 3).then(|| (at(best_i), at(best_i + best_len - 1)))
}

fn xyz(v: &Value) -> Option<P3> {
    let a = v.as_array()?;
    Some([
        a.first()?.as_f64()?,
        a.get(1)?.as_f64()?,
        a.get(2)?.as_f64()?,
    ])
}

fn cross(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// `bridge.curve_from_recipe` for the section's line/arc/nurbs dicts, exactly.
pub(super) fn curve_from_recipe(d: &Value) -> Result<NurbsCurve, String> {
    let bad = || "could not build exact intersection curve".to_string();
    let ctype = d.get("ctype").and_then(Value::as_str).unwrap_or("nurbs");
    match ctype {
        "line" => {
            let (a, b) = (xyz(&d["a"]).ok_or_else(bad)?, xyz(&d["b"]).ok_or_else(bad)?);
            Ok(crate::geom::polyline(&[a, b]))
        }
        "arc" | "circle" => {
            let c = xyz(&d["center"]).ok_or_else(bad)?;
            let n = xyz(&d["normal"]).ok_or_else(bad)?;
            let r = d["radius"].as_f64().ok_or_else(bad)?;
            let x = match xyz(&d["xaxis"]) {
                Some(x) => x,
                None => {
                    // bridge._any_perpendicular
                    let a = if n[0].abs() < 0.9 {
                        [1.0, 0.0, 0.0]
                    } else {
                        [0.0, 1.0, 0.0]
                    };
                    let v = cross(n, a);
                    let m = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
                    [v[0] / m, v[1] / m, v[2] / m]
                }
            };
            let y = cross(n, x);
            let t0 = d.get("start").and_then(Value::as_f64).unwrap_or(0.0);
            let t1 = d
                .get("end")
                .and_then(Value::as_f64)
                .unwrap_or(std::f64::consts::TAU);
            let at = |t: f64| -> P3 {
                std::array::from_fn(|i| c[i] + r * (t.cos() * x[i] + t.sin() * y[i]))
            };
            if ctype == "circle" || ((t1 - t0) - std::f64::consts::TAU).abs() < 1e-9 {
                let xs: P3 = std::array::from_fn(|i| t0.cos() * x[i] + t0.sin() * y[i]);
                return Ok(crate::geom::circle(c, r, xs, cross(n, xs)));
            }
            crate::geom::arc3(at(t0), at((t0 + t1) / 2.0), at(t1)).ok_or_else(bad)
        }
        "nurbs" => {
            let poles: Vec<P3> = d["poles"]
                .as_array()
                .ok_or_else(bad)?
                .iter()
                .map(xyz)
                .collect::<Option<_>>()
                .ok_or_else(bad)?;
            let weights: Vec<f64> = match d.get("weights").and_then(Value::as_array) {
                Some(w) if !w.is_empty() => w
                    .iter()
                    .map(Value::as_f64)
                    .collect::<Option<_>>()
                    .ok_or_else(bad)?,
                _ => vec![1.0; poles.len()],
            };
            let degree = d["degree"].as_u64().ok_or_else(bad)? as usize;
            let knots: Vec<f64> = d["knots"]
                .as_array()
                .ok_or_else(bad)?
                .iter()
                .map(Value::as_f64)
                .collect::<Option<_>>()
                .ok_or_else(bad)?;
            if weights.len() != poles.len() || knots.len() + 1 != poles.len() + degree {
                return Err(format!(
                    "curve_from_recipe: {} knots but rhino3dm wants {} for {} poles at degree {degree}",
                    knots.len(),
                    (poles.len() + degree).saturating_sub(1),
                    poles.len()
                ));
            }
            let rational = weights.iter().any(|w| (w - 1.0).abs() > 1e-12);
            let cvs = poles
                .iter()
                .zip(&weights)
                .flat_map(|(q, &w)| [q[0] * w, q[1] * w, q[2] * w, w])
                .collect();
            Ok(NurbsCurve {
                order: degree + 1,
                knots,
                cvs,
                rational,
            })
        }
        other => Err(format!(
            "could not build exact intersection curve ({other})"
        )),
    }
}

/// `native_intersect._recipe_descriptor`.
fn descriptor(rec: &Value) -> policy::SectionEdgeDescriptor {
    let ctype = rec.get("ctype").and_then(Value::as_str).unwrap_or("nurbs");
    let f = |v: &Value| xyz(v).unwrap_or([0.0; 3]);
    let d = |p: P3, q: P3| {
        ((p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2) + (p[2] - q[2]).powi(2)).sqrt()
    };
    match ctype {
        "line" => {
            let (a, b) = (f(&rec["a"]), f(&rec["b"]));
            policy::SectionEdgeDescriptor {
                kind: policy::EDGE_KIND_LINE,
                degree: 1,
                pole_count: 2,
                closed: false,
                start: a,
                end: b,
                mid: std::array::from_fn(|i| 0.5 * (a[i] + b[i])),
            }
        }
        "arc" | "circle" => {
            let c = f(&rec["center"]);
            let n = f(&rec["normal"]);
            let r = rec["radius"].as_f64().unwrap_or(0.0);
            let x = xyz(&rec["xaxis"]).unwrap_or(if n[0].abs() < 0.9 {
                [1.0, 0.0, 0.0]
            } else {
                [0.0, 1.0, 0.0]
            });
            let mut y = cross(n, x);
            let ym = (y[0] * y[0] + y[1] * y[1] + y[2] * y[2]).sqrt();
            let ym = if ym == 0.0 { 1.0 } else { ym };
            y = y.map(|v| v / ym);
            let t0 = rec.get("start").and_then(Value::as_f64).unwrap_or(0.0);
            let t1 = rec
                .get("end")
                .and_then(Value::as_f64)
                .unwrap_or(std::f64::consts::TAU);
            let closed = ctype == "circle" || ((t1 - t0) - std::f64::consts::TAU).abs() < 1e-9;
            let at = |t: f64| -> P3 {
                std::array::from_fn(|i| c[i] + r * (t.cos() * x[i] + t.sin() * y[i]))
            };
            policy::SectionEdgeDescriptor {
                kind: if closed { 2 } else { 3 },
                degree: 2,
                pole_count: if closed { 7 } else { 3 },
                closed,
                start: at(t0),
                end: at(t1),
                mid: at(0.5 * (t0 + t1)),
            }
        }
        _ => {
            let poles: Vec<P3> = rec
                .get("poles")
                .and_then(Value::as_array)
                .map(|p| p.iter().map(f).collect())
                .unwrap_or_default();
            let p0 = poles.first().copied().unwrap_or([0.0; 3]);
            let p1 = poles.last().copied().unwrap_or(p0);
            let pm = poles.get(poles.len() / 2).copied().unwrap_or(p0);
            let closed = rec
                .get("periodic")
                .and_then(Value::as_bool)
                .unwrap_or(false)
                || (poles.len() >= 2 && d(p0, p1) <= 1e-9);
            policy::SectionEdgeDescriptor {
                kind: match ctype {
                    "polyline" => policy::EDGE_KIND_POLYLINE,
                    "nurbs" => policy::EDGE_KIND_NURBS,
                    _ => 0,
                },
                degree: rec.get("degree").and_then(Value::as_u64).unwrap_or(0) as u32,
                pole_count: poles.len() as u32,
                closed,
                start: p0,
                end: p1,
                mid: pm,
            }
        }
    }
}

#[cfg(feature = "exact")]
fn detail_text(buf: &[u8]) -> String {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

/// `occt_backend.curve_shape_intersection`: `(points, overlap edge count)`.
#[cfg(feature = "exact")]
pub(super) fn curve_shape(profile: &Value, shape: &Value) -> Result<(Vec<P3>, u64), String> {
    extern "C" {
        fn narwhal_geometry_core_curve_section_v1(
            input: *const u8,
            input_length: usize,
            points: *mut f64,
            capacity: usize,
            edges: *mut u64,
            detail: *mut u8,
            detail_capacity: usize,
        ) -> i64;
    }
    let payload = serde_json::json!({"shape": shape, "profile": profile, "tol": 1e-7}).to_string();
    let mut capacity = 16usize;
    loop {
        let mut points = vec![0.0f64; 3 * capacity];
        let mut edges = 0u64;
        let mut detail = vec![0u8; 1024];
        let count = unsafe {
            narwhal_geometry_core_curve_section_v1(
                payload.as_ptr(),
                payload.len(),
                points.as_mut_ptr(),
                capacity,
                &mut edges,
                detail.as_mut_ptr(),
                detail.len(),
            )
        };
        if count < 0 {
            let d = detail_text(&detail);
            return Err(if d.is_empty() {
                format!("the curve/shape section failed ({count})")
            } else {
                d
            });
        }
        let count = count as usize;
        if count <= capacity {
            let pts = (0..count)
                .map(|k| [points[3 * k], points[3 * k + 1], points[3 * k + 2]])
                .collect();
            return Ok((pts, edges));
        }
        capacity = count;
    }
}
#[cfg(not(feature = "exact"))]
pub(super) fn curve_shape(_: &Value, _: &Value) -> Result<(Vec<P3>, u64), String> {
    Err("native curve section unavailable".into())
}

/// `occt_backend.shape_section`: the section's curve recipes.
#[cfg(feature = "exact")]
fn shape_section(a: &Value, b: &Value) -> Result<Vec<Value>, String> {
    extern "C" {
        fn narwhal_geometry_core_shape_section_v1(
            input: *const u8,
            input_length: usize,
            output: *mut u8,
            capacity: usize,
            detail: *mut u8,
            detail_capacity: usize,
        ) -> i64;
    }
    let payload = serde_json::json!({"a": a, "b": b}).to_string();
    let mut capacity = 1 << 16;
    loop {
        let mut out = vec![0u8; capacity];
        let mut detail = vec![0u8; 1024];
        let n = unsafe {
            narwhal_geometry_core_shape_section_v1(
                payload.as_ptr(),
                payload.len(),
                out.as_mut_ptr(),
                capacity,
                detail.as_mut_ptr(),
                detail.len(),
            )
        };
        if n < 0 {
            let d = detail_text(&detail);
            return Err(if d.is_empty() {
                format!("the surface section failed ({n})")
            } else {
                d
            });
        }
        let n = n as usize;
        if n <= capacity {
            if n == 0 {
                return Ok(Vec::new());
            }
            return serde_json::from_slice(&out[..n]).map_err(|e| e.to_string());
        }
        capacity = n;
    }
}
#[cfg(not(feature = "exact"))]
fn shape_section(_: &Value, _: &Value) -> Result<Vec<Value>, String> {
    Err("native surface section unavailable".into())
}

/// `IntersectCmd._surface_surface_curves`.
pub(super) fn surface_surface(a: &Value, b: &Value) -> Result<Vec<NurbsCurve>, String> {
    let recipes = shape_section(a, b)?;
    if recipes.is_empty() {
        return Ok(Vec::new());
    }
    let descs: Vec<_> = recipes.iter().map(descriptor).collect();
    let order = policy::order_section_edges(&descs).map_err(|e| match e {
        policy::SectionPolicyError::PolylineRefused => {
            "exact surface intersection refused a polyline approximation".to_string()
        }
        e => format!("section edge ordering refused ({})", e.code()),
    })?;
    order
        .into_iter()
        .map(|k| {
            curve_from_recipe(&recipes[k])
                .map_err(|e| format!("could not build exact intersection curve ({e})"))
        })
        .collect()
}

/// What intersecting pairs of objects gave so far, and what could not be done.
#[derive(Default)]
pub(super) struct Found {
    pub(super) points: Vec<P3>,
    pub(super) pieces: Vec<NurbsCurve>,
    pub(super) notes: Vec<String>,
}

impl Found {
    pub(super) fn count(&self) -> usize {
        self.points.len() + self.pieces.len()
    }

    /// Two named curves: their crossing points, or the part of `a` that runs along `b`.
    pub(super) fn curves(&mut self, (na, a): (&str, &NurbsCurve), (nb, b): (&str, &NurbsCurve)) {
        if let Some((t0, t1)) = overlap(a, b, 1e-6) {
            let piece = (t1 > t0)
                .then(|| {
                    narwhal_pure_core::nurbs_trim::trimmed(
                        a.order, a.rational, &a.knots, &a.cvs, t0, t1,
                    )
                })
                .flatten();
            match piece {
                Some((knots, cvs)) => self.pieces.push(NurbsCurve {
                    order: a.order,
                    knots,
                    cvs,
                    rational: a.rational,
                }),
                None => self
                    .notes
                    .push(format!("an overlap of {na} and {nb} could not be cut out")),
            }
            return;
        }
        match narwhal_pure_core::curvex::curve_curve_hits(view(a), view(b), 1e-6, 40) {
            Some(hits) => self.points.extend(hits.into_iter().map(|h| h.point)),
            None => self.notes.push(format!(
                "{na} x {nb}: curve/curve: the pair is not one Rust intersects"
            )),
        }
    }

    /// A named curve and a named exact shape: the points where the curve meets it.
    pub(super) fn curve_surface(
        &mut self,
        (cname, c): (&str, &NurbsCurve),
        (sname, shape): (&str, &Value),
    ) {
        match curve_shape(&super::curve_profile(c), shape) {
            Ok((_, edges)) if edges > 0 => self.notes.push(format!(
                "{cname} x {sname}: the curve lies in a face -- an overlap curve \
                 there is not implemented yet"
            )),
            Ok((hits, _)) => self.points.extend(hits),
            Err(e) => self.notes.push(format!("{cname} x {sname}: {e}")),
        }
    }

    /// Two named exact shapes: their section curves.
    pub(super) fn surfaces(&mut self, (na, a): (&str, &Value), (nb, b): (&str, &Value)) {
        match surface_surface(a, b) {
            Ok(c) => self.pieces.extend(c),
            Err(e) => self.notes.push(format!("{na} x {nb}: {e}")),
        }
    }
}

impl App {
    /// The points, then the curves, as new objects named `Intersect<n>` on the layer of
    /// `like`: ONE Undo record, or none when nothing was found.
    pub(super) fn add_found(&mut self, found: Found, like: Option<hd::Id>) -> Result<(), String> {
        if found.count() == 0 {
            return Ok(());
        }
        let geoms: Vec<Geometry> = (found.points.into_iter().map(Geometry::Point))
            .chain(found.pieces.into_iter().map(Geometry::Curve))
            .collect();
        let layer = like.and_then(|f| self.layer_id_of(f));
        let attrs = self.history.named("Intersect", vec![layer; geoms.len()]);
        self.history.set_new_attrs(attrs, Vec::new());
        let done = self
            .history
            .add_all(&mut self.scene.doc, geoms, crate::edit::DEFAULT_COLOR);
        self.scene.rebuild();
        done.map(|_| ())
    }

    pub(super) fn master_recipe(&self, id: hd::Id) -> Result<(Value, bool), String> {
        let a = self.history.authority.as_ref().ok_or("no document")?;
        let bytes = a
            .doc
            .exact_shape_of(id)
            .map_err(|e| e.message().to_string())?;
        let planar = hd::Master::measure(bytes.clone())
            .ok()
            .and_then(|m| m.summary.get("face_types").cloned())
            .is_some_and(|f| f == serde_json::json!({"PLANE": 1}));
        Ok((native_master_recipe(&bytes), planar))
    }

    /// Intersect on `ids` (Python IntersectCmd.execute). `extra` carries the
    /// Intersect `SubCrv` picker's ephemeral exact span(s): inputs that are
    /// never document objects -- the source curve stays intact ("temporarily
    /// shorten").
    pub(super) fn intersect(
        &mut self,
        ids: &[hd::Id],
        infinite: bool,
        extra: &[NurbsCurve],
    ) -> Changed {
        let say = |a: &mut App, m: String| {
            a.hud.cmd.message(m);
            a.sync();
            quiet()
        };
        let mut curves: Vec<(String, NurbsCurve)> = Vec::new();
        let mut surfaces: Vec<(String, Value)> = Vec::new();
        let mut skipped: Vec<String> = Vec::new();
        let (mut first_curve, mut first_surface) = (None, None);
        for &id in ids {
            let nm = self.label_of(id);
            match self.geometry_of(id) {
                Some(Geometry::Curve(c)) => {
                    first_curve.get_or_insert(id);
                    curves.push((nm, c))
                }
                None => {}
                Some(g) => {
                    let exact = !matches!(
                        g,
                        Geometry::Mesh { .. }
                            | Geometry::Point(_)
                            | Geometry::Annotation { .. }
                            | Geometry::Instance(_)
                    );
                    let shape = if exact {
                        self.master_recipe(id).ok()
                    } else {
                        None
                    };
                    if infinite {
                        match shape {
                            Some((s, true)) => {
                                first_surface.get_or_insert(id);
                                surfaces.push((
                                    nm,
                                    serde_json::json!({"kind": "infinite_plane", "a": s}),
                                ))
                            }
                            _ => {
                                return say(
                                    self,
                                    format!(
                                        "Intersect: InfinitePlane needs a planar surface, and \
                                         {nm} is not one; nothing was created"
                                    ),
                                )
                            }
                        }
                    } else {
                        match shape {
                            Some((s, _)) => {
                                first_surface.get_or_insert(id);
                                surfaces.push((nm, s))
                            }
                            None if matches!(g, Geometry::Mesh { .. }) => {
                                skipped.push(format!("{nm} (proxy-only brep has no exact master)"))
                            }
                            None => skipped.push(format!("{nm} (no exact surface)")),
                        }
                    }
                }
            }
        }
        for c in extra {
            curves.push(("SubCrv".to_string(), c.clone()));
        }
        if curves.len() + surfaces.len() < 2 {
            let mut msg = "Intersect: select at least two objects".to_string();
            if !skipped.is_empty() {
                msg += &format!(" ({})", skipped.join(", "));
            }
            return say(self, msg);
        }
        let mut found = Found::default();
        for i in 0..curves.len() {
            for j in i + 1..curves.len() {
                let (na, a) = &curves[i];
                let (nb, b) = &curves[j];
                found.curves((na, a), (nb, b));
            }
        }
        for (cname, c) in &curves {
            for (sname, shape) in &surfaces {
                found.curve_surface((cname, c), (sname, shape));
            }
        }
        if surfaces.len() > 1 {
            if infinite {
                // OURS: with InfinitePlane every selected planar surface has
                // already contributed its unbounded plane to the curve hits
                // above -- the same kernel path as the single-surface case
                // (today's app computes those curve-plane hits too; its
                // blanket "not implemented yet" note claimed more than was
                // missing). What is still missing is plane x plane: sectioning
                // the infinite planes with each other -- so say so only when
                // that is the only thing that could have produced output (no
                // curves were selected).
                if curves.is_empty() {
                    found.notes.push(
                        "InfinitePlane: intersecting the infinite planes with each \
                         other is not implemented yet"
                            .into(),
                    );
                }
            } else {
                for (i, j) in policy::plan_surface_pairs(surfaces.len()).unwrap_or_default() {
                    let (a, b) = (&surfaces[i], &surfaces[j]);
                    found.surfaces((&a.0, &a.1), (&b.0, &b.1));
                }
            }
        }
        let n = found.count();
        let mut notes = std::mem::take(&mut found.notes);
        if let Err(e) = self.add_found(found, first_curve.or(first_surface)) {
            return say(self, format!("Intersect: {e}"));
        }
        let mut msg = if n == 0 && surfaces.len() > 1 && curves.is_empty() && notes.is_empty() {
            "Found 0 intersections (no intersection).".to_string()
        } else {
            format!("Found {n} intersection{}.", if n == 1 { "" } else { "s" })
        };
        if !skipped.is_empty() {
            notes.push(format!("skipped {}", skipped.join(", ")));
        }
        if !notes.is_empty() {
            msg += &format!(" ({})", notes.join("; "));
        }
        self.hud.cmd.message(msg);
        self.sync();
        Changed {
            redraw: true,
            geometry: n > 0,
            upload: n > 0,
        }
    }
}

/// An exact shape as the `native_master` recipe the section functions read.
pub(super) fn native_master_recipe(bytes: &[u8]) -> Value {
    use base64::Engine as _;
    let data = base64::engine::general_purpose::STANDARD.encode(bytes);
    serde_json::json!({"kind": "native_master", "data": data})
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;

    fn said(a: &App, line: &str) -> bool {
        a.hud.cmd.transcript().iter().any(|l| l.starts_with(line))
    }
    fn select(a: &mut App, ks: &[u32]) {
        a.scene.selected = ks.to_vec();
        a.sync();
    }
    /// The last transcript line: a running tool emits its prompt as a message,
    /// so the last line is the current prompt (the runner's own prompt is for
    /// command_core sessions, not host tools).
    fn last_line(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    /// The section recipes rebuild exactly: a line is degree 1 on [0, length], an arc
    /// the rational quadratic through its ends, a full circle 9 CVs.
    #[test]
    fn recipes_become_exact_curves() {
        let l = curve_from_recipe(&serde_json::json!({"ctype":"line","a":[0,0,0],"b":[3,4,0]}))
            .unwrap();
        assert_eq!((l.order, l.knots.clone()), (2, vec![0.0, 5.0]));
        let c = curve_from_recipe(&serde_json::json!({"ctype":"arc","center":[1,0,0],
            "normal":[0,0,1],"xaxis":[1,0,0],"radius":2.0,"start":0.0,
            "end":std::f64::consts::TAU}))
        .unwrap();
        assert_eq!(c.cvs.len(), 36);
        assert!((c.cvs[0] - 3.0).abs() < 1e-15 && c.rational);
        let q = curve_from_recipe(&serde_json::json!({"ctype":"arc","center":[0,0,0],
            "normal":[0,0,1],"xaxis":[1,0,0],"radius":1.0,"start":0.0,
            "end":std::f64::consts::FRAC_PI_2}))
        .unwrap();
        let end = &q.cvs[q.cvs.len() - 4..];
        assert!((end[0] / end[3]).abs() < 1e-15 && (end[1] / end[3] - 1.0).abs() < 1e-15);
        let n = curve_from_recipe(&serde_json::json!({"ctype":"nurbs","degree":2,
            "poles":[[0,0,0],[1,1,0],[2,0,0]],"weights":[1,0.5,1],"knots":[0,0,1,1]}))
        .unwrap();
        assert_eq!(&n.cvs[4..8], &[0.5, 0.5, 0.0, 0.5]);
    }

    /// MEASURED (research note 075): crossing lines give one point, collinear
    /// overlapping lines the shared part (2,0,0)-(4,0,0), a miss "Found 0 intersections.".
    #[test]
    fn curves_like_python() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        typed(&mut a, "Line\n2,-1,0\n2,1,0\n");
        select(&mut a, &[0, 1]);
        typed(&mut a, "Intersect\n");
        assert!(
            said(&a, "Found 1 intersection."),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let p = a.scene.doc.objects.iter().find_map(|o| match o.geometry {
            Geometry::Point(p) => Some(p),
            _ => None,
        });
        let p = p.expect("a point");
        assert!((p[0] - 2.0).abs() < 1e-9 && p[1].abs() < 1e-9, "{p:?}");

        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        typed(&mut a, "Line\n2,0,0\n6,0,0\n");
        select(&mut a, &[0, 1]);
        typed(&mut a, "Intersect\n");
        assert!(
            said(&a, "Found 1 intersection."),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let Geometry::Curve(c) = &a.scene.doc.objects[2].geometry else {
            panic!("an overlap curve")
        };
        let x0 = c.cvs[0] / c.cvs[3];
        let x1 = c.cvs[c.cvs.len() - 4] / c.cvs[c.cvs.len() - 1];
        assert!(
            (x0 - 2.0).abs() < 0.04 && (x1 - 4.0).abs() < 0.04,
            "{x0} {x1}"
        );

        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        typed(&mut a, "Line\n0,1,0\n4,1,0\n");
        select(&mut a, &[0, 1]);
        typed(&mut a, "Intersect\n");
        assert!(said(&a, "Found 0 intersections."));
        select(&mut a, &[0]);
        typed(&mut a, "Intersect\n");
        assert!(said(&a, "Intersect: select at least two objects"));
    }

    /// Curve x solid hits the exact faces; solid x solid sections exactly (a cylinder
    /// cut by a box face is a circle, not a polyline).
    #[cfg(feature = "exact")]
    #[test]
    fn surfaces_section_exactly() {
        let mut a = app();
        typed(&mut a, "Cylinder\n0,0,0\n2\n5\n");
        typed(&mut a, "Line\n-5,0,2\n5,0,2\n");
        select(&mut a, &[0, 1]);
        typed(&mut a, "Intersect\n");
        assert!(
            said(&a, "Found 2 intersections."),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let mut a = app();
        typed(&mut a, "Cylinder\n0,0,0\n2\n5\n");
        typed(&mut a, "Box\n-5,-5,3\n5,5,3\n4\n");
        select(&mut a, &[0, 1]);
        typed(&mut a, "Intersect\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(said(&a, "Found 1 intersection."), "{t}");
        // The box's top is an analytic PLANE, so OCCT returns the circle at z=3 as one
        // exact closed edge (a B-spline box face split it at the cylinder's seam into
        // two); every point lies on it.
        let mut n = 0;
        for o in &a.scene.doc.objects {
            let Geometry::Curve(c) = &o.geometry else {
                continue;
            };
            n += 1;
            let e = narwhal_pure_core::nearest::Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)
                .unwrap();
            let (t0, t1) = e.domain();
            for k in 0..=50 {
                let [x, y, z] = e.point(t0 + (t1 - t0) * k as f64 / 50.0);
                assert!(((x * x + y * y).sqrt() - 2.0).abs() < 1e-6 && (z - 3.0).abs() < 1e-9);
            }
        }
        assert_eq!(n, 1, "the one section edge");
    }

    /// Intersect `SubCrv` (MEASURED in VM 2026-12-18, session run_df0daf0b):
    /// `subcrv` at "Select objects to intersect:" enters "Select curve to
    /// temporarily shorten:"; the documented Start/End picks (subcrv.htm) cut
    /// the exact span, which joins the selection as an ephemeral input and the
    /// source stays intact.
    #[test]
    fn intersect_subcrv_flow() {
        let mut a = app();
        // Source (0,0,0)-(10,0,0); a crossing line at x=5 (inside the span
        // (2,0,0)-(8,0,0)) and one at x=12 (on the FULL line, outside the
        // span -- with the span as input it must NOT be hit).
        typed(&mut a, "Line\n0,0,0\n10,0,0\n");
        typed(&mut a, "Line\n5,-1,0\n5,1,0\n");
        typed(&mut a, "Line\n12,-1,0\n12,1,0\n");
        let source = a.scene.doc.objects[0].id_string();
        let (source_knots, source_cvs) = match &a.scene.doc.objects[0].geometry {
            Geometry::Curve(c) => (c.knots.clone(), c.cvs.clone()),
            g => panic!("not a curve: {g:?}"),
        };

        typed(&mut a, "Intersect\n");
        assert_eq!(
            last_line(&a),
            "Select objects to intersect ( InfinitePlane=No  SubCrv ):"
        );
        typed(&mut a, "subcrv\n");
        assert_eq!(last_line(&a), "Select curve to temporarily shorten:");
        typed(&mut a, &format!("{source}\n"));
        assert_eq!(last_line(&a), "Start of curve:");
        typed(&mut a, "2,0,0\n");
        assert_eq!(last_line(&a), "End of curve:");
        typed(&mut a, "8,0,0\n");
        assert_eq!(
            last_line(&a),
            "Select objects to intersect ( InfinitePlane=No  SubCrv ):",
            "the picker returns to the selection prompt"
        );
        // The x=5 crossing line is the other input; Enter runs span x line.
        select(&mut a, &[1]);
        typed(&mut a, "\n");
        assert!(
            said(&a, "Found 1 intersection."),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let p = a
            .scene
            .doc
            .objects
            .iter()
            .find_map(|o| match o.geometry {
                Geometry::Point(p) => Some(p),
                _ => None,
            })
            .expect("a point");
        assert!((p[0] - 5.0).abs() < 1e-9 && p[1].abs() < 1e-9, "{p:?}");
        // "Temporarily shorten": the source is untouched and the span never
        // became a document object -- 3 lines + 1 point.
        assert_eq!(a.scene.doc.objects.len(), 4, "the span must stay ephemeral");
        let Geometry::Curve(after) = &a.scene.doc.objects[0].geometry else {
            panic!("the source vanished")
        };
        assert_eq!(after.knots, source_knots, "the source was modified");
        assert_eq!(after.cvs, source_cvs, "the source was modified");

        // The span really shortened the input: the x=12 crossing lies on the
        // FULL source line but outside the picked span (2..8).
        let mut b = app();
        typed(&mut b, "Line\n0,0,0\n10,0,0\n");
        typed(&mut b, "Line\n12,-1,0\n12,1,0\n");
        let source = b.scene.doc.objects[0].id_string();
        typed(
            &mut b,
            &format!("Intersect\nsubcrv\n{source}\n2,0,0\n8,0,0\n"),
        );
        select(&mut b, &[1]);
        typed(&mut b, "\n");
        assert!(
            said(&b, "Found 0 intersections."),
            "{:?}",
            b.hud.cmd.transcript()
        );
    }

    /// `subcrv_span` cuts the exact sub-curve and applies the documented
    /// direction rule (subcrv.htm: "The order you pick the start and end
    /// determines the curve's direction"). Hand-computed in this codebase's
    /// curve format (every CV carries a weight, `CV_STRIDE` 4; knots are
    /// non-repeated, `count + order - 2`): the source is the line
    /// (0,0,0)-(10,0,0) -- order 2, knots [0,10], two CVs at (0,0,0) and
    /// (10,0,0) with weight 1. On a line the parameter is arc length over the
    /// knot span, so a pick at (2,0,0) projects to t=2 and (8,0,0) to t=8.
    #[test]
    fn intersect_subcrv_span_exact() {
        let src = NurbsCurve {
            order: 2,
            knots: vec![0.0, 10.0],
            cvs: vec![0.0, 0.0, 0.0, 1.0, 10.0, 0.0, 0.0, 1.0],
            rational: false,
        };
        let ends = |c: &NurbsCurve| {
            let n = narwhal_pure_core::nearest::Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)
                .unwrap();
            let (t0, t1) = n.domain();
            (n.point(t0), n.point(t1))
        };
        let span = subcrv_span(&src, [2.0, 0.0, 0.0], [8.0, 0.0, 0.0]).unwrap();
        let (s, e) = ends(&span);
        assert!(
            (s[0] - 2.0).abs() < 1e-9 && s[1].abs() < 1e-9,
            "span starts at the start pick: {s:?}"
        );
        assert!(
            (e[0] - 8.0).abs() < 1e-9 && e[1].abs() < 1e-9,
            "span ends at the end pick: {e:?}"
        );
        // Start picked AFTER end reverses the span.
        let rev = subcrv_span(&src, [8.0, 0.0, 0.0], [2.0, 0.0, 0.0]).unwrap();
        let (s, e) = ends(&rev);
        assert!(
            (s[0] - 8.0).abs() < 1e-9,
            "reversed span starts at 8: {s:?}"
        );
        assert!((e[0] - 2.0).abs() < 1e-9, "reversed span ends at 2: {e:?}");
        // Both picks on the same point: no span, named refusal.
        assert!(subcrv_span(&src, [2.0, 0.0, 0.0], [2.0, 0.0, 0.0]).is_err());
    }

    /// Picker refusals: a non-curve source by name, an unknown name, an empty
    /// Enter at the source prompt re-prompts ("Nothing selected", the shared
    /// SubCrv step's wording), a non-point answer at a Start/End prompt is an
    /// unknown answer, and an empty Enter there cancels (the point-prompt
    /// convention).
    #[test]
    fn intersect_subcrv_refusals() {
        let mut a = app();
        typed(&mut a, "Plane\n0,0,0\n4,3,0\n");
        let plane = a.scene.doc.objects[0].id_string();
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        let line = a.scene.doc.objects[1].id_string();

        // A non-curve source is refused by name; the picker stays open -- the
        // next curve name reaches "Start of curve:".
        typed(&mut a, &format!("Intersect\nsubcrv\n{plane}\n"));
        assert!(
            said(&a, "Intersect: SubCrv needs a curve"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        typed(&mut a, "NoSuchThing\n");
        assert!(
            said(&a, "Intersect: no object named 'NoSuchThing'"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        typed(&mut a, &format!("{line}\n"));
        assert_eq!(last_line(&a), "Start of curve:");
        // Start/End picks: a non-point answer, then an empty Enter cancels
        // (the point-prompt convention).
        typed(&mut a, "abc\n");
        assert!(
            said(&a, "Unknown answer \"abc\""),
            "{:?}",
            a.hud.cmd.transcript()
        );
        typed(&mut a, "\n");
        assert!(said(&a, "Cancelled"), "{:?}", a.hud.cmd.transcript());
        assert_eq!(a.scene.doc.objects.len(), 2, "the refusals changed nothing");

        // Empty Enter at the source prompt with nothing selected re-prompts
        // ("Nothing selected") and the picker stays open.
        typed(&mut a, &format!("Intersect\nsubcrv\n\n{line}\n"));
        assert!(said(&a, "Nothing selected"), "{:?}", a.hud.cmd.transcript());
        assert_eq!(last_line(&a), "Start of curve:");
    }

    /// `InfinitePlane=Yes` (option token; today's app docstring: the curve
    /// meets the UNBOUNDED plane of each selected planar surface, so hits
    /// beyond the surface's boundary count). The planar-surface producer whose
    /// exact master measures as ONE PLANE face (MEASURED: {"PLANE": 1},
    /// bounds x [0,4] / y [0,0] / z [0,4]) is a line extruded with Solid=No:
    /// the face lies in the plane y=0 over x in [0,4], z in [0,4]. The
    /// crossing line (6,-1,0)-(6,1,0) meets y=0 at its midpoint (6,0,0) --
    /// beyond the face in x -- so bounded finds nothing and the unbounded
    /// plane gives exactly one hit.
    #[cfg(feature = "exact")]
    #[test]
    fn intersect_infinite_plane() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        a.scene.selected = vec![0];
        typed(&mut a, "ExtrudeCrv\nSolid=No\n4\n");
        typed(&mut a, "Line\n6,-1,0\n6,1,0\n");
        // objects: 0=the source line, 1=the planar face (plane y=0), 2=crossing.
        // Bounded: the crossing line misses the face -> no output.
        select(&mut a, &[1, 2]);
        typed(&mut a, "Intersect\n");
        assert!(
            said(&a, "Found 0 intersections."),
            "{:?}",
            a.hud.cmd.transcript()
        );
        // InfinitePlane=Yes: the unbounded plane y=0 is hit at (6,0,0).
        a.scene.selected.clear();
        a.sync();
        typed(&mut a, "Intersect\n");
        typed(&mut a, "InfinitePlane\n");
        select(&mut a, &[1, 2]);
        typed(&mut a, "\n");
        assert!(
            said(&a, "Found 1 intersection."),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let p = a
            .scene
            .doc
            .objects
            .iter()
            .find_map(|o| match o.geometry {
                Geometry::Point(p) => Some(p),
                _ => None,
            })
            .expect("a point");
        assert!(
            (p[0] - 6.0).abs() < 1e-9 && p[1].abs() < 1e-9 && p[2].abs() < 1e-9,
            "{p:?}"
        );
    }

    /// InfinitePlane with SEVERAL surfaces (the Q12 scope): each selected
    /// planar surface contributes its unbounded plane, so one crossing line
    /// meets both. Hand-computed on the MEASURED faces (a line extruded with
    /// Solid=No is one PLANE face; the first lies in y=0 over x [0,4], z
    /// [0,4]): face1 is the line (0,0,0)-(4,0,0) extruded (plane y=0), face2
    /// is the line (0,2,0)-(4,2,0) extruded (plane y=2 over the same extent);
    /// the crossing line is (2,-1,-2)+t*(0,4,1), meeting y=0 at t=0.25 ->
    /// (2,0,-1.75) and y=2 at t=0.75 -> (2,2,-1.25) -- both beyond BOTH faces
    /// (z<0), so bounded finds nothing and the two unbounded planes give
    /// exactly two hits. OURS: the plane x plane sectioning stays unimplemented
    /// and is named as such only when no curves could produce hits.
    #[cfg(feature = "exact")]
    #[test]
    fn intersect_infinite_plane_multiple_surfaces() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        a.scene.selected = vec![0];
        typed(&mut a, "ExtrudeCrv\nSolid=No\n4\n");
        typed(&mut a, "Line\n0,2,0\n4,2,0\n");
        a.scene.selected = vec![2];
        typed(&mut a, "ExtrudeCrv\nSolid=No\n4\n");
        typed(&mut a, "Line\n2,-1,-2\n2,3,-1\n");
        // objects: 0=line1, 1=face(y=0), 2=line2, 3=face(y=2), 4=crossing.
        select(&mut a, &[1, 3, 4]);
        typed(&mut a, "Intersect\n");
        assert!(
            said(&a, "Found 0 intersections."),
            "{:?}",
            a.hud.cmd.transcript()
        );
        a.scene.selected.clear();
        a.sync();
        typed(&mut a, "Intersect\n");
        typed(&mut a, "InfinitePlane\n");
        select(&mut a, &[1, 3, 4]);
        typed(&mut a, "\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(said(&a, "Found 2 intersections."), "{t}");
        assert!(
            !t.contains("not implemented yet"),
            "the curve-plane hits are implemented: {t}"
        );
        let mut pts: Vec<[f64; 3]> = a
            .scene
            .doc
            .objects
            .iter()
            .filter_map(|o| match o.geometry {
                Geometry::Point(p) => Some(p),
                _ => None,
            })
            .collect();
        pts.sort_by(|u, v| u[2].partial_cmp(&v[2]).unwrap());
        assert_eq!(pts.len(), 2);
        assert!(
            (pts[0][0] - 2.0).abs() < 1e-9
                && pts[0][1].abs() < 1e-9
                && (pts[0][2] + 1.75).abs() < 1e-9,
            "{:?}",
            pts[0]
        );
        assert!(
            (pts[1][0] - 2.0).abs() < 1e-9
                && (pts[1][1] - 2.0).abs() < 1e-9
                && (pts[1][2] + 1.25).abs() < 1e-9,
            "{:?}",
            pts[1]
        );
    }

    /// OURS: with InfinitePlane and several surfaces but NO curves, the only
    /// possible output was plane x plane sectioning -- still not implemented,
    /// and the message now names exactly that instead of claiming the whole
    /// option is unimplemented while the curve hits work. The planar faces
    /// are extruded lines (measured masters: ONE PLANE face each).
    #[cfg(feature = "exact")]
    #[test]
    fn intersect_infinite_plane_without_curves() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        a.scene.selected = vec![0];
        typed(&mut a, "ExtrudeCrv\nSolid=No\n4\n");
        typed(&mut a, "Line\n0,2,0\n4,2,0\n");
        a.scene.selected = vec![2];
        typed(&mut a, "ExtrudeCrv\nSolid=No\n4\n");
        // objects: 0=line1, 1=face(y=0), 2=line2, 3=face(y=2).
        a.scene.selected.clear();
        a.sync();
        typed(&mut a, "Intersect\n");
        typed(&mut a, "InfinitePlane\n");
        select(&mut a, &[1, 3]);
        typed(&mut a, "\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(said(&a, "Found 0 intersections."), "{t}");
        assert!(
            t.contains("intersecting the infinite planes with each other is not implemented yet"),
            "{t}"
        );
    }

    /// An object whose exact master is not ONE planar face is refused by name
    /// rather than approximated. An extruded circle is a cylindrical surface, so it
    /// can never stand for an infinite plane. (The `Plane` command's master is an exact
    /// planar face since NHF plane kind 3, so it no longer serves as the refused case.)
    #[cfg(feature = "exact")]
    #[test]
    fn intersect_infinite_plane_refuses_non_plane_master() {
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n1\n");
        a.scene.selected = vec![0];
        typed(&mut a, "ExtrudeCrv\nSolid=No\n4\n");
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        // objects: 0=circle, 1=cylindrical surface, 2=line.
        a.scene.selected.clear();
        a.sync();
        typed(&mut a, "Intersect\n");
        typed(&mut a, "InfinitePlane\n");
        select(&mut a, &[1, 2]);
        typed(&mut a, "\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("InfinitePlane needs a planar surface"), "{t}");
        assert!(t.contains("nothing was created"), "{t}");
        assert_eq!(a.scene.doc.objects.len(), 3, "the refusal created nothing");
    }

    /// A mesh has no exact surface at all, so it is refused by name in every build.
    #[test]
    fn intersect_infinite_plane_refuses_a_mesh() {
        let mut a = app();
        typed(
            &mut a,
            "MeshBox\nXCount=2\nYCount=3\nZCount=4\n0,0,0\n2,3,0\n4\n",
        );
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        a.scene.selected.clear();
        a.sync();
        typed(&mut a, "Intersect\n");
        typed(&mut a, "InfinitePlane\n");
        select(&mut a, &[0, 1]);
        typed(&mut a, "\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("InfinitePlane needs a planar surface"), "{t}");
        assert!(t.contains("nothing was created"), "{t}");
        assert_eq!(a.scene.doc.objects.len(), 2, "the refusal created nothing");
    }
}
