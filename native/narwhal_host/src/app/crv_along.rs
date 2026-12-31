//! ExtrudeCrvAlongCrv (#1293): profile curves moved along a path curve.
//!
//! The surface is the exact translational surface of the profile C and the path R:
//! pole (i, j) = C_i + (R_j - R_0), weight wC_i * wR_j, with both curves' degrees and
//! knots. The profile keeps its orientation (it is translated, never rotated), so no
//! sweep approximation is involved; OCCT receives the NURBS face as a `brep_data`
//! recipe (and recognises analytic cases: a circle along a line is a CYLINDER).
//! `Solid=Yes` closes a closed planar profile with exact planar caps (the `cap` recipe).
//! The OCCT build runs on the host's exact worker in a live session; the whole run is
//! ONE Undo record.
//!
//! OURS (flagged): the path runs from the end nearer the pick; `DeleteInput=Yes` deletes
//! the profiles (the path stays); defaults Solid=No, DeleteInput=No,
//! SplitAtTangents=No (sticky). `Output=SubD` says "not implemented yet".
//!
//! * `SubCurve` (help: "the extruded surface starts from the beginning of the curve, not
//!   the first picked point; picking the points only establishes the extrusion
//!   distance"): after the path, two points are picked along it (each projected to its
//!   closest point on the path); the path used is its EXACT sub-curve from its start to
//!   the arc length between the two picks (knot insertion, `nurbs_trim`). OURS: the
//!   distance is the absolute arc length between the picks.
//! * `ToBoundary` (help: "extrude the object to a boundary surface"): after the path, a
//!   boundary surface or polysurface is picked; the profiles are extruded in the path's
//!   direction and cut by it in OCCT (`extrude_to_boundary`, the piece touching the
//!   profile kept). A curved path builds the exact translational sweep over the whole
//!   path first and splits THAT by the boundary, keeping the start-side piece (OURS: no
//!   extension past the path end; a boundary the path does not cross is refused by name).
//! * `SplitAtTangents=Yes` (help: "tangent points on the input curve are extruded as
//!   joined edges [Yes] or as surface kinks [No]"): the profile is split exactly at every
//!   interior full-multiplicity knot and each piece becomes its own face, sewn into ONE
//!   polysurface. OURS: every C0 joint of the profile counts (tangent or kinked); the
//!   path is not split.
use super::boolean_bg::{Build, Built};
use crate::document::{Geometry, NurbsCurve};
use crate::tess::P3;
use serde_json::{json, Value};

/// Sticky options between runs.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Sticky {
    pub(super) solid: bool,
    pub(super) delete_input: bool,
    pub(super) split_at_tangents: bool,
}

/// One run's SubCurve / ToBoundary state (one-shot options typed at the path prompt).
#[derive(Clone, Debug, Default)]
pub(super) struct Run {
    pub(super) sub_curve: bool,
    pub(super) to_boundary: bool,
    /// The path picked (oriented), awaiting the SubCurve points or the boundary.
    pub(super) path: Option<NurbsCurve>,
    /// SubCurve: the picks projected on the path, as parameters.
    pub(super) picks: Vec<f64>,
}

impl Run {
    /// The prompt after the path (None: the path prompt itself).
    pub(super) fn prompt(&self) -> Option<&'static str> {
        self.path.as_ref()?;
        Some(if self.to_boundary {
            "Select boundary surface or polysurface"
        } else if self.picks.is_empty() {
            "Start of the extrusion distance along the path curve"
        } else {
            "End of the extrusion distance along the path curve"
        })
    }
}

fn yn(b: bool) -> &'static str {
    if b {
        "Yes"
    } else {
        "No"
    }
}

/// The options shown at the prompts.
pub(super) fn options(s: &Sticky) -> String {
    format!(
        "( Solid={}  DeleteInput={}  Output=Surface  SubCurve  ToBoundary  SplitAtTangents={} )",
        yn(s.solid),
        yn(s.delete_input),
        yn(s.split_at_tangents)
    )
}

/// A typed option; Err is the message to show.
pub(super) fn option(word: &str, s: &mut Sticky, run: &mut Run) -> Result<(), String> {
    let (name, value) = match word.split_once('=') {
        Some((n, v)) => (
            n.trim().to_ascii_lowercase(),
            Some(v.trim().to_ascii_lowercase()),
        ),
        None => (word.trim().to_ascii_lowercase(), None),
    };
    let flag = |cur: bool| match value.as_deref() {
        None => Ok(!cur),
        Some("yes" | "y" | "true") => Ok(true),
        Some("no" | "n" | "false") => Ok(false),
        Some(_) => Err(format!("{name} must be Yes or No")),
    };
    match name.as_str() {
        "solid" => s.solid = flag(s.solid)?,
        "deleteinput" => s.delete_input = flag(s.delete_input)?,
        "output" => match value.as_deref() {
            Some("surface") | None => {}
            _ => return Err("ExtrudeCrvAlongCrv: Output=SubD is not implemented yet".into()),
        },
        "subcurve" => {
            run.sub_curve = true;
            run.to_boundary = false;
        }
        "toboundary" => {
            run.to_boundary = true;
            run.sub_curve = false;
        }
        "splitattangents" => s.split_at_tangents = flag(s.split_at_tangents)?,
        _ => return Err(format!("ExtrudeCrvAlongCrv: unknown option {word:?}")),
    }
    Ok(())
}

/// Euclidean poles and weights of a curve.
fn poles(c: &NurbsCurve) -> (Vec<P3>, Vec<f64>) {
    c.cvs
        .chunks_exact(4)
        .map(|h| {
            let w = if c.rational { h[3] } else { 1.0 };
            ([h[0] / w, h[1] / w, h[2] / w], w)
        })
        .unzip()
}

/// The curve run backwards (exact: the poles and the mirrored knots).
pub(super) fn reversed(c: &NurbsCurve) -> NurbsCurve {
    let mut cvs: Vec<f64> = c.cvs.chunks_exact(4).rev().flatten().copied().collect();
    cvs.shrink_to_fit();
    let (lo, hi) = (c.knots[0], c.knots[c.knots.len() - 1]);
    NurbsCurve {
        order: c.order,
        knots: c.knots.iter().rev().map(|k| lo + hi - k).collect(),
        cvs,
        rational: c.rational,
    }
}

fn add(a: P3, b: P3) -> P3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dist(a: P3, b: P3) -> f64 {
    let d = sub(a, b);
    (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
}

/// The translational surface of `profile` along `path` as a one-face `brep_data` recipe:
/// u along the profile, v along the path.
pub(super) fn recipe(profile: &NurbsCurve, path: &NurbsCurve) -> Value {
    let (cp, cw) = poles(profile);
    let (rp, rw) = poles(path);
    let r0 = rp[0];
    let grid: Vec<Vec<P3>> = cp
        .iter()
        .map(|c| rp.iter().map(|r| add(*c, sub(*r, r0))).collect())
        .collect();
    let weights: Vec<Vec<f64>> = cw
        .iter()
        .map(|a| rw.iter().map(|b| a * b).collect())
        .collect();
    let (cu, cv) = (cp.len(), rp.len());
    let size = grid
        .iter()
        .flatten()
        .map(|p| dist(*p, grid[0][0]))
        .fold(0.0, f64::max);
    let edge = |poles: Vec<P3>, w: &[f64], c: &NurbsCurve| {
        json!({"degree": c.order - 1, "poles": poles, "weights": w,
            "knots": c.knots, "periodic": false})
    };
    // In loop order: v min, u max, v max (backwards), u min (backwards).
    let sides: [(Vec<P3>, &[f64], &NurbsCurve, bool); 4] = [
        ((0..cu).map(|i| grid[i][0]).collect(), &cw, profile, false),
        ((0..cv).map(|j| grid[cu - 1][j]).collect(), &rw, path, false),
        (
            (0..cu).map(|i| grid[i][cv - 1]).collect(),
            &cw,
            profile,
            true,
        ),
        ((0..cv).map(|j| grid[0][j]).collect(), &rw, path, true),
    ];
    let mut edges: Vec<Value> = Vec::new();
    let mut trims = Vec::new();
    for (line, w, c, back) in sides {
        if line.iter().all(|p| dist(*p, line[0]) <= 1e-9 * size) {
            continue;
        }
        trims.push(json!([edges.len(), back]));
        edges.push(edge(line, w, c));
    }
    json!({"kind": "brep_data", "data": {"edges": edges, "faces": [{
        "surface": {"degree_u": profile.order - 1, "degree_v": path.order - 1,
            "poles": grid, "weights": weights,
            "knots_u": profile.knots, "knots_v": path.knots},
        "reversed": false,
        "loops": [{"outer": true, "trims": trims}]}]}})
}

/// The profile's pieces at its interior full-multiplicity knots (exact partitions).
pub(super) fn pieces(c: &NurbsCurve) -> Vec<NurbsCurve> {
    let mut out = Vec::new();
    let mut rest = c.clone();
    for u in crate::geom::full_knots(c) {
        if let Some((l, r)) = crate::geom::split_at_full_knot(&rest, u) {
            out.push(l);
            rest = r;
        }
    }
    out.push(rest);
    out
}

/// One `brep_data` of several faces (each face's edges re-indexed); OCCT sews the
/// coincident edges into ONE polysurface.
fn merged(parts: Vec<Value>) -> Value {
    let (mut edges, mut faces) = (Vec::new(), Vec::new());
    for p in parts {
        let base = edges.len() as u64;
        edges.extend(p["data"]["edges"].as_array().cloned().unwrap_or_default());
        for mut f in p["data"]["faces"].as_array().cloned().unwrap_or_default() {
            for l in f["loops"].as_array_mut().into_iter().flatten() {
                for t in l["trims"].as_array_mut().into_iter().flatten() {
                    t[0] = json!(t[0].as_u64().unwrap_or(0) + base);
                }
            }
            faces.push(f);
        }
    }
    json!({"kind": "brep_data", "data": {"edges": edges, "faces": faces}})
}

/// The extrusion recipe of one profile: one face, or with `split` one face per piece.
pub(super) fn recipe_split(profile: &NurbsCurve, path: &NurbsCurve, split: bool) -> Value {
    let parts = if split { pieces(profile) } else { Vec::new() };
    if parts.len() < 2 {
        return recipe(profile, path);
    }
    merged(parts.iter().map(|p| recipe(p, path)).collect())
}

fn nurbs_of(c: &NurbsCurve) -> Option<narwhal_pure_core::nearest::Nurbs<'_>> {
    narwhal_pure_core::nearest::Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)
}

/// The parameter of the path point closest to `p`.
pub(super) fn closest_param(path: &NurbsCurve, p: P3) -> Option<f64> {
    let n = nurbs_of(path)?;
    let t = narwhal_pure_core::nearest::search(&n, p, false).t;
    t.is_finite().then_some(t)
}

/// SubCurve: the exact sub-curve of `path` from its start whose arc length is the arc
/// length between the parameters `a` and `b`.
pub(super) fn sub_path(path: &NurbsCurve, a: f64, b: f64) -> Result<NurbsCurve, String> {
    use narwhal_pure_core::arclength::ArcLengthTable;
    let n = nurbs_of(path).ok_or("the path curve has invalid data")?;
    let (t0, _) = n.domain();
    let table = ArcLengthTable::new(&n).ok_or("the path curve has no measurable length")?;
    let upto = |t: f64| -> Result<f64, String> {
        if t <= t0 {
            return Ok(0.0);
        }
        let c = super::effects_curves::cut(path, t0, t)?;
        let m = nurbs_of(&c).ok_or("the path curve has invalid data")?;
        Ok(ArcLengthTable::new(&m)
            .ok_or("the path curve has no measurable length")?
            .total())
    };
    let len = (upto(b)? - upto(a)?).abs();
    if len <= 1e-9 * table.total().max(1.0) {
        return Err("the two points are at the same place on the path".into());
    }
    let tol = 1e-12 * table.total().max(1.0);
    let t = table
        .param_at(&n, len, tol)
        .ok_or("the distance could not be found on the path")?;
    super::effects_curves::cut(path, t0, t)
}

/// ToBoundary: the straight path's direction (start to end), or None for a curved path.
pub(super) fn line_dir(path: &NurbsCurve) -> Option<P3> {
    let (p, _) = poles(path);
    let (a, b) = (p[0], p[p.len() - 1]);
    let d = sub(b, a);
    let l = dist(a, b);
    let straight = l > 1e-12
        && p.iter().all(|q| {
            let w = sub(*q, a);
            let t = (w[0] * d[0] + w[1] * d[1] + w[2] * d[2]) / (l * l);
            dist(*q, add(a, [d[0] * t, d[1] * t, d[2] * t])) <= 1e-9 * l
        });
    straight.then_some(d)
}

/// The `extrude_to_boundary` recipe of one profile.
pub(super) fn boundary_recipe(
    profile: &NurbsCurve,
    dir: P3,
    boundary: &Value,
    s: &Sticky,
) -> Value {
    json!({"kind": "extrude_to_boundary", "source": super::extrusion_profile(profile), "dir": dir,
        "boundary": boundary, "solid": s.solid, "split_at_tangents": s.split_at_tangents})
}

/// ToBoundary along a CURVED path: the exact translational sweep over the whole path
/// (capped for Solid=Yes) is split by the boundary in OCCT and the piece touching the
/// profile -- the start side -- is kept (`extrude_to_boundary` with `sweep`). `dir` is the
/// path chord, recorded only; the sweep is never re-prismed. OURS: the sweep is not
/// extended past the path end, so a boundary the path never crosses is refused by name.
pub(super) fn curved_boundary_recipe(
    profile: &NurbsCurve,
    path: &NurbsCurve,
    boundary: &Value,
    s: &Sticky,
) -> Value {
    let sweep = recipe_split(profile, path, s.split_at_tangents);
    let sweep = if s.solid {
        json!({"kind": "cap", "tolerance": 1e-6, "a": sweep})
    } else {
        sweep
    };
    let (p, _) = poles(path);
    json!({"kind": "extrude_to_boundary", "source": super::extrusion_profile(profile),
        "dir": sub(p[p.len() - 1], p[0]), "sweep": sweep, "boundary": boundary,
        "solid": s.solid, "split_at_tangents": s.split_at_tangents})
}

/// The owned build: one surface (or capped solid) per profile.
pub(super) fn build(
    profiles: Vec<(String, NurbsCurve)>,
    path: NurbsCurve,
    sticky: Sticky,
    color: [u8; 4],
    boundary: Option<Value>,
) -> Build {
    Box::new(move || {
        let mut made = Vec::new();
        for (name, c) in &profiles {
            if sticky.solid && !super::closed_planar(c) {
                return Err(format!(
                    "Solid=Yes needs closed planar profiles; {name} is not. Nothing was changed."
                ));
            }
            let r = if let Some(b) = &boundary {
                match line_dir(&path) {
                    Some(d) => boundary_recipe(c, d, b, &sticky),
                    None => curved_boundary_recipe(c, &path, b, &sticky),
                }
            } else if sticky.solid {
                json!({"kind": "cap", "tolerance": 1e-6,
                    "a": recipe_split(c, &path, sticky.split_at_tangents)})
            } else {
                recipe_split(c, &path, sticky.split_at_tangents)
            };
            let g = super::exact_solid("ExtrudeCrvAlongCrv", r)?;
            if sticky.solid {
                if let Geometry::Solid(s) = &g {
                    let closed = crate::exact::brep_bytes(s)
                        .and_then(|b| crate::exact::inspect_brep(&b))
                        .is_ok_and(|i| i.airtight == 1);
                    if !closed {
                        return Err(format!(
                            "the extrusion of {name} does not close into a solid. Nothing was changed."
                        ));
                    }
                }
            }
            made.push(g);
        }
        let n = made.len();
        let what = if sticky.solid { "solid" } else { "surface" };
        Ok(Built {
            made,
            remove: if sticky.delete_input {
                profiles.iter().map(|(n, _)| n.clone()).collect()
            } else {
                Vec::new()
            },
            color,
            extra: None,
            suffix: Some(format!(
                "ExtrudeCrvAlongCrv: {n} {what}{} created",
                if n == 1 { "" } else { "s" }
            )),
        })
    })
}

#[cfg(all(test, feature = "exact"))]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;
    use crate::app::App;
    use std::f64::consts::PI;

    fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }
    fn inspect(g: &Geometry) -> crate::exact::Inspection {
        let Geometry::Solid(s) = g else {
            panic!("not exact: {g:?}")
        };
        crate::exact::inspect_brep(&crate::exact::brep_bytes(s).unwrap()).unwrap()
    }
    fn click(a: &mut App, p: P3) {
        let (x, y) = crate::snap::project(a.scene.camera(), p).unwrap();
        a.click(x, y);
    }
    fn transcript(a: &App) -> String {
        a.hud.cmd.transcript().join("\n")
    }

    /// A circle r=2 along a vertical line of length 5, Solid=Yes: 3 faces
    /// {CYLINDER 1, PLANE 2}, closed, volume pi r^2 h, ONE Undo record.
    #[test]
    fn circle_along_a_line_is_an_exact_capped_cylinder() {
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n2\nLine\n10,0,0\n10,0,5\n");
        assert_eq!(a.scene.doc.objects.len(), 2, "{}", transcript(&a));
        a.scene.selected = vec![0];
        let n = undos(&a);
        typed(&mut a, "ExtrudeCrvAlongCrv\nSolid=Yes\n");
        click(&mut a, [10.0, 0.0, 0.5]);
        assert_eq!(undos(&a), n + 1, "{}", transcript(&a));
        assert!(transcript(&a).contains("ExtrudeCrvAlongCrv: 1 solid created"));
        let i = inspect(&a.scene.doc.objects[2].geometry);
        assert_eq!(i.face_count, 3, "{:?}", i.kinds);
        assert_eq!(
            (i.kinds[0], i.kinds[1]),
            (2, 1),
            "PLANE 2, CYLINDER 1: {:?}",
            i.kinds
        );
        assert_eq!(i.airtight, 1);
        assert!((i.volume - PI * 4.0 * 5.0).abs() < 1e-6, "{}", i.volume);
        // The profile stays where it is: the wall starts at the circle, not at the path.
        let Geometry::Solid(crate::exact::Source::Recipe(j)) = &a.scene.doc.objects[2].geometry
        else {
            panic!()
        };
        let v: Value = serde_json::from_str(j).unwrap();
        let first: P3 =
            serde_json::from_value(v["a"]["data"]["faces"][0]["surface"]["poles"][0][0].clone())
                .unwrap();
        let (cp, _) = poles(&match &a.scene.doc.objects[0].geometry {
            Geometry::Curve(c) => c.clone(),
            _ => panic!(),
        });
        assert!(dist(first, cp[0]) < 1e-12, "{first:?}");
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 2);
        // Solid=No (sticky Yes reset): the open wall alone.
        a.scene.selected = vec![0];
        typed(&mut a, "ExtrudeCrvAlongCrv\nSolid=No\n");
        click(&mut a, [10.0, 0.0, 0.5]);
        let i = inspect(&a.scene.doc.objects[2].geometry);
        assert_eq!((i.face_count, i.kinds[1]), (1, 1), "{:?}", i.kinds);
    }

    /// A circle along a quarter arc: degree 2 in both directions, and the far boundary is
    /// the profile TRANSLATED (congruent and parallel, not rotated).
    #[test]
    fn circle_along_an_arc_translates_without_rotating() {
        let profile =
            crate::geom::arc3([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [-1.0, 0.0, 0.0]).unwrap();
        let h = std::f64::consts::FRAC_1_SQRT_2;
        let path = crate::geom::arc3(
            [0.0, 0.0, 0.0],
            [10.0 * (1.0 - h), 0.0, 10.0 * h],
            [10.0, 0.0, 10.0],
        )
        .unwrap();
        let r = recipe(&profile, &path);
        let s = &r["data"]["faces"][0]["surface"];
        assert_eq!(
            (s["degree_u"].as_u64(), s["degree_v"].as_u64()),
            (Some(2), Some(2))
        );
        let grid: Vec<Vec<P3>> = serde_json::from_value(s["poles"].clone()).unwrap();
        let (cp, _) = poles(&profile);
        let (rp, _) = poles(&path);
        let shift = sub(*rp.last().unwrap(), rp[0]);
        for (i, c) in cp.iter().enumerate() {
            let q = grid[i].last().unwrap();
            assert!(dist(*q, add(*c, shift)) < 1e-12, "row {i}: {q:?}");
        }
        let mut a = app();
        a.ensure_authority().unwrap();
        for g in [profile, path] {
            a.history.add(&mut a.scene.doc, Geometry::Curve(g)).unwrap();
        }
        a.scene.rebuild();
        a.scene.selected = vec![0];
        typed(&mut a, "ExtrudeCrvAlongCrv\n");
        click(&mut a, [0.0, 0.0, 0.0]);
        let i = inspect(&a.scene.doc.objects[2].geometry);
        assert_eq!(i.face_count, 1, "{}", transcript(&a));
    }

    /// Picked near its far end, the path runs backwards: the surface goes the other way.
    #[test]
    fn the_pick_end_sets_the_direction() {
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n1\nLine\n5,0,0\n5,0,4\n");
        a.scene.selected = vec![0];
        typed(&mut a, "ExtrudeCrvAlongCrv\nSolid=No\n");
        click(&mut a, [5.0, 0.0, 3.8]);
        let Geometry::Solid(crate::exact::Source::Recipe(j)) = &a.scene.doc.objects[2].geometry
        else {
            panic!("{}", transcript(&a))
        };
        let v: Value = serde_json::from_str(j).unwrap();
        let row = &v["data"]["faces"][0]["surface"]["poles"][0];
        let far = row.as_array().unwrap().last().unwrap()[2].as_f64().unwrap();
        assert!(
            (far + 4.0).abs() < 1e-12,
            "downwards from the picked top end: {far}"
        );
    }

    /// Refusals change nothing: Solid=Yes with an open profile, a non-curve path,
    /// unimplemented options by name.
    #[test]
    fn refusals_change_nothing() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n3,0,0\nLine\n0,0,0\n0,0,4\n");
        a.scene.selected = vec![0];
        let n = undos(&a);
        typed(&mut a, "ExtrudeCrvAlongCrv\nSolid=Yes\n");
        click(&mut a, [0.0, 0.0, 1.0]);
        assert!(
            transcript(&a).contains("Solid=Yes needs closed planar profiles"),
            "{}",
            transcript(&a)
        );
        assert_eq!((undos(&a), a.scene.doc.objects.len()), (n, 2));
        typed(&mut a, "ExtrudeCrvAlongCrv\nOutput=SubD\nSolid=No\n");
        assert!(transcript(&a).contains("Output=SubD is not implemented yet"));
    }

    fn add_geom(a: &mut App, g: Geometry) -> String {
        a.ensure_authority().unwrap();
        a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
        a.scene.doc.objects.last().unwrap().id_string()
    }

    /// SubCurve: the picks 3 and 7 along a vertical path give a 4 long extrusion that
    /// starts at the profile (the path's start), not at the first pick: volume pi r^2 4,
    /// exact {CYLINDER 1, PLANE 2}, ONE Undo record.
    #[test]
    fn sub_curve_extrudes_the_distance_between_the_picks_from_the_start() {
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n1\nLine\n10,0,0\n10,0,10\n");
        let path = a.scene.doc.objects[1].id_string();
        a.scene.selected = vec![0];
        let n = undos(&a);
        typed(
            &mut a,
            &format!("ExtrudeCrvAlongCrv\nSolid=Yes\nSubCurve\n{path}\n"),
        );
        assert!(
            transcript(&a).ends_with("Start of the extrusion distance along the path curve"),
            "{}",
            transcript(&a)
        );
        typed(&mut a, "10,0,3\n11,0,7\n");
        assert_eq!(undos(&a), n + 1, "{}", transcript(&a));
        let i = inspect(&a.scene.doc.objects[2].geometry);
        assert_eq!(
            (i.face_count, i.kinds[0], i.kinds[1], i.airtight),
            (3, 2, 1, 1)
        );
        assert!((i.volume - PI * 4.0).abs() < 1e-6, "{}", i.volume);
        let (lo, hi) = crate::geom::bounds(&a.scene.doc.objects[2].geometry).unwrap();
        assert!(
            lo[2].abs() < 1e-6 && (hi[2] - 4.0).abs() < 1e-6,
            "{lo:?} {hi:?}"
        );
    }

    /// The sub-path of a curved path is exact: on a quarter circle of radius 10 the
    /// part's end is on the circle at the arc length between the picks.
    #[test]
    fn sub_path_of_an_arc_is_exact() {
        let path = crate::geom::arc3(
            [10.0, 0.0, 0.0],
            [
                10.0 * std::f64::consts::FRAC_1_SQRT_2,
                10.0 * std::f64::consts::FRAC_1_SQRT_2,
                0.0,
            ],
            [0.0, 10.0, 0.0],
        )
        .unwrap();
        let at = |deg: f64| {
            let r = deg.to_radians();
            closest_param(&path, [10.0 * r.cos(), 10.0 * r.sin(), 0.0]).unwrap()
        };
        let c = sub_path(&path, at(50.0), at(20.0)).unwrap();
        let (p, _) = poles(&c);
        let end = p[p.len() - 1];
        let want = 30f64.to_radians();
        assert!(
            dist(end, [10.0 * want.cos(), 10.0 * want.sin(), 0.0]) < 1e-9,
            "{end:?}"
        );
        assert!(dist(p[0], [10.0, 0.0, 0.0]) < 1e-12);
        assert!(c.rational && c.order == 3, "still the exact rational arc");
    }

    /// ToBoundary: a circle along a vertical line, cut by a plane at z 3: an exact
    /// capped cylinder of height 3. A curved path is refused by name.
    #[test]
    fn to_boundary_stops_at_the_boundary_surface() {
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n1\nLine\n10,0,0\n10,0,10\n");
        let path = a.scene.doc.objects[1].id_string();
        let plane = add_geom(&mut a, Geometry::Solid(crate::exact::Source::Recipe(
            r#"{"kind":"planar_face","loops":[[{"ctype":"polyline","points":[[-5,-5,3],[5,-5,3],[5,5,3],[-5,5,3],[-5,-5,3]]}]]}"#.into())));
        a.scene.selected = vec![0];
        let n = undos(&a);
        typed(
            &mut a,
            &format!("ExtrudeCrvAlongCrv\nSolid=Yes\nToBoundary\n{path}\n"),
        );
        assert!(
            transcript(&a).ends_with("Select boundary surface or polysurface"),
            "{}",
            transcript(&a)
        );
        typed(&mut a, &format!("{plane}\n"));
        assert_eq!(undos(&a), n + 1, "{}", transcript(&a));
        let i = inspect(&a.scene.doc.objects[3].geometry);
        assert_eq!(
            (i.face_count, i.kinds[0], i.kinds[1], i.airtight),
            (3, 2, 1, 1),
            "{:?}",
            i.kinds
        );
        assert!((i.volume - PI * 3.0).abs() < 1e-6, "{}", i.volume);
    }

    /// ToBoundary along a CURVED path: a circle r=1 at z 0 moved along a half-circle arc
    /// (z 0..2) and cut by the plane z 1.5. The kept piece is the START side: exactly 3
    /// faces (ONE exact BSpline sweep face and 2 planar caps -- never facets, and not a
    /// straight prism along the chord), airtight, volume
    /// pi r^2 * 1.5 (every z-slice is the unit disc). The far piece would be pi * 0.5.
    /// Solid=No keeps ONE open face. A boundary the path never reaches is refused by name.
    #[test]
    fn to_boundary_along_a_curved_path_keeps_the_start_side() {
        let plane_at = |a: &mut App, z: f64| {
            add_geom(
                a,
                Geometry::Solid(crate::exact::Source::Recipe(format!(
                    r#"{{"kind":"planar_face","loops":[[{{"ctype":"polyline","points":[[-30,-30,{z}],[30,-30,{z}],[30,30,{z}],[-30,30,{z}],[-30,-30,{z}]]}}]]}}"#
                ))),
            )
        };
        for solid in [true, false] {
            let mut a = app();
            typed(&mut a, "Circle\n0,0,0\n1\n");
            let arc = add_geom(
                &mut a,
                Geometry::Curve(
                    crate::geom::arc3([20.0, 0.0, 0.0], [21.0, 0.0, 1.0], [20.0, 0.0, 2.0])
                        .unwrap(),
                ),
            );
            let plane = plane_at(&mut a, 1.5);
            a.scene.selected = vec![0];
            let n = undos(&a);
            let yn = if solid { "Yes" } else { "No" };
            typed(
                &mut a,
                &format!("ExtrudeCrvAlongCrv\nSolid={yn}\nToBoundary\n{arc}\n{plane}\n"),
            );
            assert_eq!(undos(&a), n + 1, "{}", transcript(&a));
            let i = inspect(&a.scene.doc.objects[3].geometry);
            if solid {
                assert_eq!(
                    (i.face_count, i.kinds[0], i.airtight),
                    (3, 2, 1),
                    "{:?}",
                    i.kinds
                );
                // The side follows the ARC (one exact BSpline sweep face), not a straight
                // prism along the chord (which would be a CYLINDER of the same volume).
                assert_eq!((i.kinds[1], i.kinds[6]), (0, 1), "{:?}", i.kinds);
                assert!((i.volume - PI * 1.5).abs() < 1e-5, "{}", i.volume);
            } else {
                assert_eq!(
                    (i.face_count, i.kinds[6], i.airtight),
                    (1, 1, 0),
                    "{:?}",
                    i.kinds
                );
            }
        }
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n1\n");
        let arc = add_geom(
            &mut a,
            Geometry::Curve(
                crate::geom::arc3([20.0, 0.0, 0.0], [21.0, 0.0, 1.0], [20.0, 0.0, 2.0]).unwrap(),
            ),
        );
        let far = plane_at(&mut a, 5.0);
        let count = a.scene.doc.objects.len();
        let n = undos(&a);
        a.scene.selected = vec![0];
        typed(
            &mut a,
            &format!("ExtrudeCrvAlongCrv\nSolid=Yes\nToBoundary\n{arc}\n{far}\n"),
        );
        assert!(
            transcript(&a).contains("boundary does not split the extrusion"),
            "{}",
            transcript(&a)
        );
        assert_eq!((undos(&a), a.scene.doc.objects.len()), (n, count));
    }

    /// SplitAtTangents=Yes: an L profile (one C0 joint) along a line is TWO planar
    /// faces sewn into one polysurface (7 edges, not 8); No keeps ONE face.
    #[test]
    fn split_at_tangents_makes_one_face_per_profile_piece() {
        let run = |split: &str| {
            let mut a = app();
            add_geom(
                &mut a,
                Geometry::Curve(crate::geom::polyline(&[
                    [0.0, 0.0, 0.0],
                    [2.0, 0.0, 0.0],
                    [2.0, 2.0, 0.0],
                ])),
            );
            let path = add_geom(
                &mut a,
                Geometry::Curve(crate::geom::polyline(&[[5.0, 0.0, 0.0], [5.0, 0.0, 3.0]])),
            );
            a.scene.selected = vec![0];
            typed(
                &mut a,
                &format!("ExtrudeCrvAlongCrv\nSplitAtTangents={split}\n{path}\n"),
            );
            inspect(&a.scene.doc.objects[2].geometry)
        };
        let yes = run("Yes");
        assert_eq!(
            (yes.face_count, yes.kinds[0], yes.edge_count),
            (2, 2, 7),
            "{:?}",
            yes.kinds
        );
        let no = run("No");
        assert_eq!(no.face_count, 1);
    }

    /// In a live session the build runs on the exact worker (no OCCT on the UI thread):
    /// the same document as the synchronous path, ONE Undo step. The path typed by name
    /// runs from its start.
    #[test]
    fn a_live_extrusion_runs_on_its_worker_like_the_synchronous_path() {
        use super::super::boolean_bg_tests::{counters, doc, wait};
        let run = |background: bool| {
            let mut a = app();
            a.ensure_authority().unwrap();
            a.background_exact = background;
            typed(&mut a, "Circle\n0,0,0\n2\nLine\n10,0,0\n10,0,5\n");
            let path = a.scene.doc.objects[1].id_string();
            a.scene.selected = vec![0];
            typed(&mut a, "ExtrudeCrvAlongCrv\nSolid=Yes\n");
            let before = (
                a.scene.doc.objects.clone(),
                doc(&a).undo_count(),
                counters(),
            );
            typed(&mut a, &format!("{path}\n"));
            if background {
                assert!(a.exact_job_running(), "{}", transcript(&a));
                assert_eq!(a.scene.doc.objects, before.0, "nothing changed yet");
                wait(&mut a);
                assert_eq!(counters(), before.2, "no OCCT on the UI thread");
            }
            assert_eq!(doc(&a).undo_count(), before.1 + 1, "{}", transcript(&a));
            let i = inspect(&a.scene.doc.objects[2].geometry);
            (i.face_count, i.kinds, i.airtight, (i.volume * 1e6).round())
        };
        let live = run(true);
        assert_eq!(live, run(false));
        assert_eq!((live.0, live.2), (3, 1));
    }
}
