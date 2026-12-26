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
//! the profiles (the path stays); defaults Solid=No, DeleteInput=No (sticky). `SubCurve`,
//! `ToBoundary`, `SplitAtTangents` and `Output=SubD` say "not implemented yet".
use super::boolean_bg::{Build, Built};
use crate::document::{Geometry, NurbsCurve};
use crate::tess::P3;
use serde_json::{json, Value};

/// Sticky options between runs.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Sticky {
    pub(super) solid: bool,
    pub(super) delete_input: bool,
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
        "( Solid={}  DeleteInput={}  Output=Surface  SubCurve  ToBoundary  SplitAtTangents )",
        yn(s.solid),
        yn(s.delete_input)
    )
}

/// A typed option; Err is the message to show.
pub(super) fn option(word: &str, s: &mut Sticky) -> Result<(), String> {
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
        "subcurve" => return Err("ExtrudeCrvAlongCrv: SubCurve is not implemented yet".into()),
        "toboundary" => return Err("ExtrudeCrvAlongCrv: ToBoundary is not implemented yet".into()),
        "splitattangents" => {
            return Err("ExtrudeCrvAlongCrv: SplitAtTangents is not implemented yet".into())
        }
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

/// The owned build: one surface (or capped solid) per profile.
pub(super) fn build(
    profiles: Vec<(String, NurbsCurve)>,
    path: NurbsCurve,
    sticky: Sticky,
    color: [u8; 4],
) -> Build {
    Box::new(move || {
        let mut made = Vec::new();
        for (name, c) in &profiles {
            let mut r = recipe(c, &path);
            if sticky.solid {
                if !super::closed_planar(c) {
                    return Err(format!(
                        "Solid=Yes needs closed planar profiles; {name} is not. Nothing was changed."
                    ));
                }
                r = json!({"kind": "cap", "tolerance": 1e-6, "a": r});
            }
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
        typed(&mut a, "ExtrudeCrvAlongCrv\nSubCurve\nSolid=No\n");
        assert!(transcript(&a).contains("SubCurve is not implemented yet"));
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
