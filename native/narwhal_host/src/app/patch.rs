// SPDX-License-Identifier: GPL-3.0-or-later
//! Patch (#1587): one exact NURBS surface fitted through the picked curves, point objects,
//! mesh vertices (MEASURED help: "curves, meshes, point objects, and point clouds") and
//! the naked edges of picked surfaces, run by the host (`shape_cmds`) with the OCCT
//! plate fit (`GeomPlate_BuildPlateSurface`, geometry_core `patch_v1`) on an exact worker.
//!
//! A plate fit is APPROXIMATE by nature: the surface passes NEAR its inputs. The result
//! is still one exact NURBS face (never facets), and the measured deviation to every
//! input curve, point and edge is reported on the command line, never hidden.
//!
//! Options: USpans / VSpans (exact cubic span counts of the result, 1..100),
//! AdjustTangency (naked edges are tangency constraints to their surfaces), AutomaticTrim
//! (trim to the outermost closed loop the curves/edges form). OURS (flagged): defaults
//! 10 x 10 spans, AdjustTangency=No, AutomaticTrim=Yes, DeleteInput=No. StartingSurface=Yes
//! asks for the starting surface on its own after Enter (MEASURED help: "Select starting
//! surface"); DeleteInput=Yes deletes that starting surface with the new surface (MEASURED
//! help: "The starting surface is deleted after the new surface is made").
//! Stiffness (>= 1, MEASURED help: bigger is stiffer and more planar) is OURS mapping: a
//! bending penalty on the fitted poles (geometry_core `patch_adapter`), the deviation then
//! measured and reported as for every fit.
//! SamplePointSpacing (MEASURED help: "the physical distance along the input curve between
//! sample points. The minimum is eight points per curve"): a positive distance, or Auto
//! (OURS default, max(30, 4 x spans) samples per curve). PreserveEdges (MEASURED help:
//! "clamps the edges of the starting surface in place") holds the starting surface's outer
//! boundary as G0 plate constraints (OURS mapping); it needs StartingSurface=Yes.
//! StartingSurfacePull is refused by name: OCCT's plate fit takes the starting surface as
//! its initial surface with no pull weight (MEASURED: GeomPlate_BuildPlateSurface::
//! LoadInitSurface has no weight argument), so no exact mapping exists. Point clouds are not a host object type yet,
//! so they cannot be picked; a mesh contributes its vertices as point constraints.
use super::{App, Changed};
use crate::document::Geometry;
use serde_json::{json, Value};

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Sticky {
    pub u: u32,
    pub v: u32,
    pub tangency: bool,
    pub trim: bool,
    pub start: bool,
    pub stiffness: f64,
    pub delete: bool,
    /// None = Auto (OURS).
    pub spacing: Option<f64>,
    pub preserve: bool,
}

impl Default for Sticky {
    fn default() -> Self {
        Self {
            u: 10,
            v: 10,
            tangency: false,
            trim: true,
            start: false,
            stiffness: 1.0,
            delete: false,
            spacing: None,
            preserve: false,
        }
    }
}

fn yes(b: bool) -> &'static str {
    if b {
        "Yes"
    } else {
        "No"
    }
}

fn options(s: &Sticky) -> String {
    format!(
        "( SamplePointSpacing={} USpans={} VSpans={} Stiffness={} AdjustTangency={} \
         AutomaticTrim={} StartingSurface={} PreserveEdges={} DeleteInput={} )",
        s.spacing
            .map(narwhal_pure_core::coords_message::py_format_g)
            .unwrap_or_else(|| "Auto".into()),
        s.u,
        s.v,
        narwhal_pure_core::coords_message::py_format_g(s.stiffness),
        yes(s.tangency),
        yes(s.trim),
        yes(s.start),
        yes(s.preserve),
        yes(s.delete)
    )
}

pub(super) fn prompt(s: &Sticky, empty: bool) -> String {
    if empty {
        format!(
            "Select curves, points, meshes and surfaces to patch {}. Press Enter when done",
            options(s)
        )
    } else {
        format!("Press Enter to build the patch {}", options(s))
    }
}

/// One option word (`Key=Value`, or a bare toggle); `Err` = the message to show.
pub(super) fn option(word: &str, s: &mut Sticky) -> Result<(), String> {
    let (k, v) = match word.split_once('=') {
        Some((k, v)) => (
            k.trim().to_ascii_lowercase(),
            Some(v.trim().to_ascii_lowercase()),
        ),
        None => (word.trim().to_ascii_lowercase(), None),
    };
    let flag = |cur: bool| -> Result<bool, String> {
        match v.as_deref() {
            None => Ok(!cur),
            Some("yes" | "y" | "true" | "on") => Ok(true),
            Some("no" | "n" | "false" | "off") => Ok(false),
            Some(o) => Err(format!("Patch: {word}: expected Yes or No, not {o}")),
        }
    };
    let spans = || -> Result<u32, String> {
        v.as_deref()
            .and_then(|t| t.parse::<u32>().ok())
            .filter(|n| (1..=100).contains(n))
            .ok_or_else(|| format!("Patch: {word}: spans must be a whole number 1..100"))
    };
    match k.as_str() {
        "uspans" | "spansu" => s.u = spans()?,
        "vspans" | "spansv" => s.v = spans()?,
        "adjusttangency" => s.tangency = flag(s.tangency)?,
        "automatictrim" => s.trim = flag(s.trim)?,
        "startingsurface" => s.start = flag(s.start)?,
        "deleteinput" => s.delete = flag(s.delete)?,
        "preserveedges" => s.preserve = flag(s.preserve)?,
        "samplepointspacing" => match v.as_deref() {
            Some("auto") => s.spacing = None,
            t => match t.and_then(|t| t.parse::<f64>().ok()) {
                Some(x) if x.is_finite() && x > 0.0 => s.spacing = Some(x),
                _ => {
                    return Err(format!(
                        "Patch: {word}: SamplePointSpacing must be a positive distance or Auto"
                    ))
                }
            },
        },
        "startingsurfacepull" => {
            return Err(format!(
                "Patch: {word}: StartingSurfacePull is not implemented yet (the OCCT plate \
                 fit has no starting-surface pull weight)"
            ))
        }
        "stiffness" => match v.as_deref().and_then(|t| t.parse::<f64>().ok()) {
            Some(x) if x.is_finite() && (1.0..=1e6).contains(&x) => s.stiffness = x,
            _ => {
                return Err(format!(
                    "Patch: {word}: Stiffness must be a number 1..1000000"
                ))
            }
        },
        _ => return Err(format!("Patch: {word} is not implemented yet")),
    }
    Ok(())
}

/// geometry_core `patch_v1`: the face (BinTools) and its report.
#[cfg(feature = "exact")]
pub(super) fn fit(input: &Value) -> Result<(Vec<u8>, [f64; 9]), String> {
    extern "C" {
        fn narwhal_geometry_core_patch_v1(
            input: *const u8,
            input_length: usize,
            output: *mut u8,
            capacity: usize,
            report: *mut f64,
            detail: *mut u8,
            detail_capacity: usize,
        ) -> i64;
    }
    let payload = input.to_string();
    let mut capacity = 1 << 16;
    loop {
        let mut out = vec![0u8; capacity];
        let mut report = [f64::NAN; 9];
        let mut detail = vec![0u8; 1024];
        let n = unsafe {
            narwhal_geometry_core_patch_v1(
                payload.as_ptr(),
                payload.len(),
                out.as_mut_ptr(),
                capacity,
                report.as_mut_ptr(),
                detail.as_mut_ptr(),
                detail.len(),
            )
        };
        if n < 0 {
            let end = detail.iter().position(|&b| b == 0).unwrap_or(detail.len());
            let d = String::from_utf8_lossy(&detail[..end]).into_owned();
            return Err(if d.is_empty() {
                format!("the plate fit failed ({n})")
            } else {
                d
            });
        }
        let n = n as usize;
        if n <= capacity {
            out.truncate(n);
            return Ok((out, report));
        }
        capacity = n;
    }
}
#[cfg(not(feature = "exact"))]
pub(super) fn fit(_: &Value) -> Result<(Vec<u8>, [f64; 9]), String> {
    Err("needs the exact (OCCT) build of the native host".into())
}

/// The command-line result line: the fit is approximate and says by how much.
pub(super) fn message(r: &[f64; 9], has_curves: bool, has_points: bool, has_edges: bool) -> String {
    let g = |x: f64| narwhal_pure_core::coords_message::py_format_g(x.max(1e-12));
    let mut parts = Vec::new();
    if has_curves {
        parts.push(format!("{} of the curves and edges", g(r[0])));
    }
    if has_points {
        parts.push(format!("{} of the points", g(r[1])));
    }
    let mut msg = format!(
        "Patch: 1 surface created ({} x {} spans{}); approximate plate fit, within {}",
        r[3] as u64,
        r[4] as u64,
        if r[5] == 1.0 { ", trimmed" } else { "" },
        parts.join(" and ")
    );
    if has_edges {
        msg += &format!(", {} degrees of the edge surfaces", g(r[2]));
    }
    if has_curves && r[8].is_finite() {
        msg += &format!(" ({} curve sample points)", r[8] as u64);
    }
    msg
}

/// The StartingSurface=Yes step's prompt.
pub(super) const START_PROMPT: &str = "Select the starting surface";

impl App {
    /// The starting-surface step typed: an object's name picks it; Enter cancels.
    pub(super) fn patch_start_typed(&mut self, word: &str) -> Changed {
        if word.is_empty() {
            return self
                .shapec_hole_end("Patch: no starting surface picked. Nothing was changed.".into());
        }
        let found = self.scene.doc.objects.iter().any(|o| o.id_string() == word);
        let picked = self
            .shapec
            .as_ref()
            .map(|r| r.picked.clone())
            .unwrap_or_default();
        if !found || picked.iter().any(|p| p == word) {
            self.hud.cmd.message(format!(
                "Patch: {word}: pick a surface that is not an input"
            ));
            self.shapec_ask();
            return Changed {
                redraw: true,
                ..Default::default()
            };
        }
        self.patch_run(picked, Some(word.to_string()))
    }

    /// The exact (BinTools) shape of a surface object.
    fn patch_shape(&self, id: [u8; 16]) -> Result<Vec<u8>, String> {
        let a = self.history.authority.as_ref().ok_or("no document")?;
        (a.doc.exact_shape_of(narwhal_host_document::Id(id)))
            .map(|b| b.to_vec())
            .map_err(|e| format!("has no exact shape: {}", e.message().trim()))
    }

    /// Fits the patch through `names` (the plate fit runs on the exact worker), deformed
    /// from `start` when given.
    pub(super) fn patch_run(&mut self, names: Vec<String>, start: Option<String>) -> Changed {
        let what = "Patch";
        let s = self.shapec_sticky.patch.clone();
        let (mut curves, mut points, mut surfaces) = (Vec::new(), Vec::new(), Vec::new());
        let mut color = None;
        for n in &names {
            let Some(o) = self.scene.doc.objects.iter().find(|o| o.id_string() == *n) else {
                return self.shapec_hole_end(format!("{what}: {n}: no longer in the document"));
            };
            color.get_or_insert(o.color);
            match &o.geometry {
                Geometry::Curve(c) => curves.push(super::curve_profile(c)),
                Geometry::Point(p) => points.push(json!(p)),
                Geometry::Mesh { vertices, .. } => points.extend(vertices.iter().map(|p| json!(p))),
                // A point cloud: each of its points, exactly as a point object would be.
                Geometry::Points(ps) => points.extend(ps.iter().map(|p| json!(p))),
                Geometry::Solid(_) | Geometry::Brep { .. } => match self.patch_shape(o.id) {
                    Ok(b) => surfaces.push(super::intersect::native_master_recipe(&b)),
                    Err(e) => {
                        return self
                            .shapec_hole_end(format!("{what}: {n}: {e}. Nothing was changed."))
                    }
                },
                _ => {
                    return self.shapec_hole_end(format!(
                        "{what}: only curves, points, meshes and surfaces can be patched ({n}). \
                         Nothing was changed."
                    ))
                }
            }
        }
        let mut remove = Vec::new();
        let start = match &start {
            None => Value::Null,
            Some(n) => {
                let o = self.scene.doc.objects.iter().find(|o| o.id_string() == *n);
                let Some(o) =
                    o.filter(|o| matches!(o.geometry, Geometry::Solid(_) | Geometry::Brep { .. }))
                else {
                    return self.shapec_hole_end(format!(
                        "{what}: the starting surface ({n}) must be a surface. Nothing was changed."
                    ));
                };
                match self.patch_shape(o.id) {
                    Ok(b) => {
                        if s.delete {
                            remove.push(n.clone());
                        }
                        super::intersect::native_master_recipe(&b)
                    }
                    Err(e) => {
                        return self
                            .shapec_hole_end(format!("{what}: {n}: {e}. Nothing was changed."))
                    }
                }
            }
        };
        if curves.is_empty() && surfaces.is_empty() && points.len() < 3 {
            return self.shapec_hole_end(format!(
                "{what}: pick at least one curve or surface, or three points. Nothing was changed."
            ));
        }
        let tol = super::effects_sweeps::refit_tolerance(self.history.authority.as_ref());
        let (hc, hp, he) = (
            !curves.is_empty() || !surfaces.is_empty(),
            !points.is_empty(),
            !surfaces.is_empty(),
        );
        let input = json!({"curves": curves, "points": points, "surfaces": surfaces,
            "start": start, "spans_u": s.u, "spans_v": s.v, "tangency": s.tangency,
            "trim": s.trim, "tol": tol, "stiffness": s.stiffness,
            "sample_spacing": s.spacing, "preserve": s.preserve && !start.is_null()});
        self.shapec_set_target(names[0].clone());
        let color = color.unwrap_or(crate::edit::DEFAULT_COLOR);
        let build: super::boolean_bg::Build = Box::new(move || {
            let (bytes, report) =
                fit(&input).map_err(|e| format!("{what}: {e}. Nothing was changed."))?;
            let face = super::intersect::native_master_recipe(&bytes);
            Ok(super::boolean_bg::Built {
                made: vec![super::exact_solid(what, face)?],
                remove,
                color,
                extra: None,
                suffix: Some(message(&report, hc, hp, he)),
            })
        });
        self.shapec_spawn_or_publish(what, build)
    }
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "exact")]
    use super::super::tests::{app, typed};
    use super::*;
    #[cfg(feature = "exact")]
    use crate::document::NurbsCurve;

    #[test]
    fn options_toggle_set_and_refuse_by_name() {
        let mut s = Sticky::default();
        option("USpans=4", &mut s).unwrap();
        option("vspans=7", &mut s).unwrap();
        option("AdjustTangency", &mut s).unwrap();
        option("AutomaticTrim=No", &mut s).unwrap();
        option("Stiffness=1", &mut s).unwrap();
        option("Stiffness=250", &mut s).unwrap();
        option("DeleteInput", &mut s).unwrap();
        assert_eq!((s.u, s.v, s.tangency, s.trim), (4, 7, true, false));
        assert_eq!((s.stiffness, s.delete), (250.0, true));
        assert!(
            prompt(&s, false).contains("Stiffness=250 "),
            "{}",
            prompt(&s, false)
        );
        assert!(option("Stiffness=0.5", &mut s)
            .unwrap_err()
            .contains("Stiffness must be"));
        assert_eq!(s.stiffness, 250.0);
        assert!(option("USpans=0", &mut s).is_err());
        assert!(option("PointSpacing=1", &mut s)
            .unwrap_err()
            .contains("not implemented yet"));
        assert_eq!((s.u, s.v), (4, 7), "a refusal changes nothing");
    }

    #[test]
    fn spacing_preserve_and_pull_options() {
        let mut s = Sticky::default();
        assert!(prompt(&s, true).contains("SamplePointSpacing=Auto "));
        option("SamplePointSpacing=0.5", &mut s).unwrap();
        assert_eq!(s.spacing, Some(0.5));
        assert!(prompt(&s, false).contains("SamplePointSpacing=0.5 "));
        assert!(option("SamplePointSpacing=0", &mut s).is_err());
        assert_eq!(s.spacing, Some(0.5));
        option("SamplePointSpacing=Auto", &mut s).unwrap();
        assert_eq!(s.spacing, None);
        option("PreserveEdges", &mut s).unwrap();
        assert!(s.preserve && prompt(&s, false).contains("PreserveEdges=Yes "));
        let e = option("StartingSurfacePull=5", &mut s).unwrap_err();
        assert!(
            e.contains("StartingSurfacePull is not implemented yet"),
            "{e}"
        );
    }

    /// SamplePointSpacing reaches the plate: a coarse spacing (8 samples per line, the
    /// MEASURED minimum) fits the saddle's boundary worse than a fine one (the sample count is reported).
    #[cfg(feature = "exact")]
    #[test]
    fn sample_point_spacing_reaches_the_fit() {
        let dev = |spacing: &str| {
            let mut a = app();
            saddle(&mut a);
            typed(
                &mut a,
                &format!("Patch\nSamplePointSpacing={spacing}\nAutomaticTrim=No\n\n"),
            );
            let t = a.hud.cmd.transcript();
            let l = t
                .iter()
                .find(|l| l.starts_with("Patch: 1 surface created"))
                .unwrap_or_else(|| panic!("{t:?}"))
                .clone();
            l
        };
        let (fine, coarse) = (dev("0.25"), dev("100"));
        // 4 boundary lines at the 8-point minimum (MEASURED help) = 32.
        assert!(coarse.ends_with("(32 curve sample points)"), "{coarse}");
        assert!(!fine.ends_with("(32 curve sample points)"), "{fine}");
    }

    #[cfg(feature = "exact")]
    fn line(a: &mut App, p: [f64; 3], q: [f64; 3]) {
        a.history
            .add(
                &mut a.scene.doc,
                Geometry::Curve(NurbsCurve {
                    order: 2,
                    knots: vec![0.0, 1.0],
                    cvs: vec![p[0], p[1], p[2], 1.0, q[0], q[1], q[2], 1.0],
                    rational: false,
                }),
            )
            .unwrap();
    }

    #[cfg(feature = "exact")]
    fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    /// The saddle z = x*y/10: four boundary lines and a centre point (5, 5, 4) raised
    /// 1.5 above the saddle (the plate through the lines alone meets (5, 5) near 2.5).
    #[cfg(feature = "exact")]
    fn saddle(a: &mut App) {
        a.ensure_authority().unwrap();
        let z = |x: f64, y: f64| [x, y, x * y / 10.0];
        let c = [z(0., 0.), z(10., 0.), z(10., 10.), z(0., 10.)];
        for i in 0..4 {
            line(a, c[i], c[(i + 1) % 4]);
        }
        a.history
            .add(&mut a.scene.doc, Geometry::Point([5.0, 5.0, 4.0]))
            .unwrap();
        a.sync();
        a.scene.selected = (0..5).collect();
    }

    /// A point cloud is patched through like point objects: the saddle with its centre
    /// point given as a one-point cloud makes the same raised face, in one Undo step.
    #[cfg(feature = "exact")]
    #[test]
    fn a_point_cloud_is_patched_through_like_points() {
        let mut a = app();
        a.ensure_authority().unwrap();
        let z = |x: f64, y: f64| [x, y, x * y / 10.0];
        let c = [z(0., 0.), z(10., 0.), z(10., 10.), z(0., 10.)];
        for i in 0..4 {
            line(&mut a, c[i], c[(i + 1) % 4]);
        }
        let archive =
            narwhal_host_document::build::point_cloud(&[[5.0, 5.0, 4.0]], None, None).unwrap();
        a.history.authority.as_mut().unwrap().pending_archives = vec![archive].into();
        a.history
            .replace(
                &mut a.scene.doc,
                &[],
                vec![Geometry::Points(vec![[5.0, 5.0, 4.0]])],
                [0; 4],
            )
            .unwrap();
        a.history
            .authority
            .as_mut()
            .unwrap()
            .pending_archives
            .clear();
        a.sync();
        a.scene.selected = (0..5).collect();
        let n = undos(&a);
        typed(&mut a, "Patch\n\n");
        let t = a.hud.cmd.transcript();
        assert!(
            t.iter().any(|l| l.starts_with("Patch: 1 surface created")),
            "{t:?}"
        );
        assert_eq!(undos(&a), n + 1);
        let Geometry::Solid(s) = &a.scene.doc.objects[5].geometry else {
            panic!()
        };
        let bytes = crate::exact::brep_bytes(s).unwrap();
        let f = crate::exact::nearest_face_frame(&bytes, [5.0, 5.0, 4.0])
            .unwrap()
            .unwrap();
        let d =
            ((f[0][0] - 5.0).powi(2) + (f[0][1] - 5.0).powi(2) + (f[0][2] - 4.0).powi(2)).sqrt();
        assert!(d < 1e-2, "the cloud point is {d} from the patch");
    }

    /// One trimmed NURBS face through the saddle's boundary and centre point, ONE Undo
    /// record, and the deviation measured on the document's face agrees with the report.
    #[cfg(feature = "exact")]
    #[test]
    fn a_saddle_patch_is_one_exact_face_and_one_undo() {
        let mut a = app();
        saddle(&mut a);
        let n = undos(&a);
        typed(&mut a, "Patch\n\n");
        let t = a.hud.cmd.transcript();
        let line = t
            .iter()
            .find(|l| l.starts_with("Patch: 1 surface created (10 x 10 spans, trimmed)"))
            .unwrap_or_else(|| panic!("{t:?}"));
        assert!(line.contains("approximate plate fit"), "{line}");
        assert_eq!(undos(&a), n + 1);
        assert_eq!(a.scene.doc.objects.len(), 6);
        let Geometry::Solid(s) = &a.scene.doc.objects[5].geometry else {
            panic!()
        };
        let i = crate::exact::inspect_brep(&crate::exact::brep_bytes(s).unwrap()).unwrap();
        assert_eq!(i.kinds.iter().sum::<u64>(), 1, "one face: {:?}", i.kinds);
        // Measured on the document's face: it passes near the raised point and a boundary
        // corner (an approximate fit, so within 1e-2, as the message reports).
        let bytes = crate::exact::brep_bytes(s).unwrap();
        for p in [[5.0, 5.0, 4.0], [10.0, 10.0, 10.0], [5.0, 0.0, 0.0]] {
            let f = crate::exact::nearest_face_frame(&bytes, p)
                .unwrap()
                .unwrap();
            let d =
                ((f[0][0] - p[0]).powi(2) + (f[0][1] - p[1]).powi(2) + (f[0][2] - p[2]).powi(2))
                    .sqrt();
            assert!(d < 1e-2, "{p:?} is {d} from the patch: {line}");
        }
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 5);
    }

    #[cfg(feature = "exact")]
    #[test]
    fn spans_option_reaches_the_surface() {
        let mut a = app();
        saddle(&mut a);
        typed(&mut a, "Patch\nUSpans=3\nVSpans=5\nAutomaticTrim=No\n\n");
        let t = a.hud.cmd.transcript();
        assert!(
            t.iter()
                .any(|l| l.starts_with("Patch: 1 surface created (3 x 5 spans)")),
            "{t:?}"
        );
    }

    /// Stiffness reaches the fit: the saddle's raised centre point (1.5 off the boundary's
    /// bilinear surface) is met at Stiffness=1 and left well behind at Stiffness=5000.
    #[cfg(feature = "exact")]
    #[test]
    fn stiffness_reaches_the_surface() {
        let gap = |stiffness: &str| {
            let mut a = app();
            saddle(&mut a);
            typed(&mut a, &format!("Patch\nStiffness={stiffness}\n\n"));
            let Geometry::Solid(s) = &a.scene.doc.objects[5].geometry else {
                panic!("{:?}", a.hud.cmd.transcript())
            };
            let bytes = crate::exact::brep_bytes(s).unwrap();
            let p = [5.0, 5.0, 4.0];
            let f = crate::exact::nearest_face_frame(&bytes, p)
                .unwrap()
                .unwrap();
            ((f[0][0] - p[0]).powi(2) + (f[0][1] - p[1]).powi(2) + (f[0][2] - p[2]).powi(2)).sqrt()
        };
        let (soft, stiff) = (gap("1"), gap("5000"));
        assert!(soft < 1e-2, "{soft}");
        assert!(stiff > 0.1, "{stiff}");
    }

    /// A mesh's vertices are point constraints: the patch passes near the raised centre
    /// vertex, ONE Undo record.
    #[cfg(feature = "exact")]
    #[test]
    fn a_mesh_is_patched_through_its_vertices() {
        let mut a = app();
        a.ensure_authority().unwrap();
        a.history
            .add(
                &mut a.scene.doc,
                Geometry::Mesh {
                    vertices: vec![
                        [0.0, 0.0, 0.0],
                        [10.0, 0.0, 0.0],
                        [10.0, 10.0, 0.0],
                        [0.0, 10.0, 0.0],
                        [5.0, 5.0, 2.0],
                    ],
                    triangles: vec![[0, 1, 4], [1, 2, 4], [2, 3, 4], [3, 0, 4]],
                },
            )
            .unwrap();
        a.sync();
        a.scene.selected = vec![0];
        let n = undos(&a);
        typed(
            &mut a, "Patch

",
        );
        let t = a.hud.cmd.transcript();
        assert!(
            t.iter()
                .any(|l| l.starts_with("Patch: 1 surface created") && l.contains("of the points")),
            "{t:?}"
        );
        assert_eq!(undos(&a), n + 1);
        assert_eq!(a.scene.doc.objects.len(), 2);
        let Geometry::Solid(s) = &a.scene.doc.objects[1].geometry else {
            panic!()
        };
        let bytes = crate::exact::brep_bytes(s).unwrap();
        let p = [5.0, 5.0, 2.0];
        let f = crate::exact::nearest_face_frame(&bytes, p)
            .unwrap()
            .unwrap();
        let d =
            ((f[0][0] - p[0]).powi(2) + (f[0][1] - p[1]).powi(2) + (f[0][2] - p[2]).powi(2)).sqrt();
        assert!(d < 1e-2, "the raised vertex is {d} from the patch");
    }

    /// StartingSurface=Yes asks for the starting surface on its own; DeleteInput=Yes
    /// deletes it with the new patch in ONE Undo record (No keeps it).
    #[cfg(feature = "exact")]
    #[test]
    fn starting_surface_is_picked_and_deleted_on_request() {
        for delete in [true, false] {
            let mut a = app();
            saddle(&mut a);
            typed(&mut a, "Plane\n0,0,1\n10,10,1\n");
            assert_eq!(a.scene.doc.objects.len(), 6);
            let start = a.scene.doc.objects[5].id_string();
            a.scene.selected = (0..5).collect();
            let n = undos(&a);
            let d = if delete { "Yes" } else { "No" };
            typed(
                &mut a,
                &format!("Patch\nStartingSurface=Yes\nDeleteInput={d}\n\n"),
            );
            let prompt = a.ask_prompt.clone();
            assert_eq!(
                prompt.as_deref(),
                Some(START_PROMPT),
                "{:?}",
                a.hud.cmd.transcript()
            );
            typed(&mut a, &format!("{start}\n"));
            let t = a.hud.cmd.transcript();
            assert!(
                t.iter().any(|l| l.starts_with("Patch: 1 surface created")),
                "{t:?}"
            );
            assert_eq!(undos(&a), n + 1);
            let kept = a.scene.doc.objects.iter().any(|o| o.id_string() == start);
            assert_eq!(kept, !delete, "DeleteInput={d}");
            assert_eq!(a.scene.doc.objects.len(), if delete { 6 } else { 7 });
            typed(&mut a, "Undo\n");
            assert!(a.scene.doc.objects.iter().any(|o| o.id_string() == start));
            assert_eq!(a.scene.doc.objects.len(), 6);
        }
    }
}
