//! `LineThroughPt` (#352): one exact line fitted through the selected point objects,
//! run by the host; the fit is `narwhal_pure_core::line_fit`.
//!
//! OURS: control points, meshes and every other non-point object are refused; the
//! documented mesh, control point and point cloud inputs are later slices.

use super::curves1::approx_deviation;
use super::App;
use crate::document::Geometry;
use crate::tess::P3;
use narwhal_host_document as hd;
use narwhal_pure_core::line_fit;

impl App {
    /// Adds the fitted line as one object in one Undo step; a refusal changes nothing.
    pub(super) fn line_through_points(&mut self, names: &[String]) -> Result<String, String> {
        if !self.sel_points.is_empty() {
            return Err("control points are not implemented yet".into());
        }
        let mut points: Vec<P3> = Vec::new();
        for n in names {
            let Some(o) = self.scene.doc.objects.iter().find(|o| &o.id_string() == n) else {
                return Err(format!("no object named '{n}'"));
            };
            let label = self.label_of(hd::Id(o.id));
            match &o.geometry {
                Geometry::Point(p) => {
                    if !points.contains(p) {
                        points.push(*p);
                    }
                }
                Geometry::Mesh { .. } => {
                    return Err(format!(
                        "'{label}' is a mesh; mesh vertices are not implemented yet"
                    ))
                }
                _ => return Err(format!("'{label}' is not a point object")),
            }
        }
        let fit = line_fit::fit_line(&points).map_err(|code| match code {
            line_fit::ERR_TOO_FEW => "at least two distinct point objects are required",
            line_fit::ERR_COINCIDENT => "all points coincide",
            line_fit::ERR_NO_DIRECTION => "the points have no dominant direction",
            _ => "the points could not be fitted",
        })?;
        let line = Geometry::Curve(crate::geom::polyline(&[fit.start, fit.end]));
        let made = self.publish_curves("Line", vec![line], vec![None], &[])?;
        Ok(format!(
            "Created {} from {} distinct points (least-squares fit; {})",
            made[0],
            points.len(),
            approx_deviation(fit.max_deviation)
        ))
    }
}

#[cfg(test)]
mod tests {
    use crate::app::tests::{app, typed};
    use crate::app::App;
    use crate::document::{Geometry, NurbsCurve};

    fn said(a: &App, text: &str) -> bool {
        a.hud.cmd.transcript().iter().any(|l| l.contains(text))
            || a.prompts_seen.iter().any(|l| l.contains(text))
    }

    fn with_points(points: &[&str]) -> App {
        let mut a = app();
        for p in points {
            typed(&mut a, &format!("Point\n{p}\n"));
        }
        a.scene.selected = (0..points.len() as u32).collect();
        a.sync();
        a
    }

    fn line_of(a: &App, k: usize) -> NurbsCurve {
        match &a.scene.doc.objects[k].geometry {
            Geometry::Curve(c) => c.clone(),
            g => panic!("not a curve: {g:?}"),
        }
    }

    fn ends(c: &NurbsCurve) -> [[f64; 3]; 2] {
        assert_eq!((c.order, c.cvs.len()), (2, 8), "one degree-1 segment");
        [0, 4].map(|i| [c.cvs[i], c.cvs[i + 1], c.cvs[i + 2]])
    }

    fn near(a: [f64; 3], b: [f64; 3], tol: f64) {
        assert!((0..3).all(|i| (a[i] - b[i]).abs() <= tol), "{a:?} vs {b:?}");
    }

    #[test]
    fn collinear_points_give_one_exact_line_in_one_undo_step() {
        let mut a = with_points(&["0,0,0", "1,1,0", "1,1,0", "2,2,0", "3,3,0"]);
        typed(&mut a, "LineThroughPt\n");
        assert!(
            said(
                &a,
                "Created Line1 from 4 distinct points (least-squares fit; approximate: largest deviation 0)"
            ),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(a.scene.doc.objects.len(), 6);
        let [s, e] = ends(&line_of(&a, 5));
        near(s, [0.0, 0.0, 0.0], 1e-12);
        near(e, [3.0, 3.0, 0.0], 1e-12);
        assert!(a.history.undo(&mut a.scene.doc));
        assert_eq!(a.scene.doc.objects.len(), 5, "one Undo removes the line");
        assert!(a.history.redo(&mut a.scene.doc));
        assert_eq!(ends(&line_of(&a, 5)), [s, e]);
    }

    /// x = 0..3, y = (0, .1, -.1, 0): Sxx = 5, Sxy = -0.1, Syy = 0.02, centroid
    /// (1.5, 0, 0), so the axis is at 0.5 atan(-0.2 / 4.98) to X and the ends are the
    /// projections of (0,0,0) and (3,0,0).
    #[test]
    fn noisy_points_fit_the_principal_axis() {
        let mut a = with_points(&["0,0,0", "1,0.1,0", "2,-0.1,0", "3,0,0"]);
        typed(&mut a, "LineThroughPt\n");
        assert!(
            said(
                &a,
                "(least-squares fit; approximate: largest deviation 0.0899"
            ),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let [s, e] = ends(&line_of(&a, 4));
        let t = 0.5 * (-0.2f64 / 4.98).atan();
        let half = 1.5 * t.cos();
        near(s, [1.5 - half * t.cos(), -half * t.sin(), 0.0], 1e-12);
        near(e, [1.5 + half * t.cos(), half * t.sin(), 0.0], 1e-12);
    }

    #[test]
    fn points_picked_after_the_command_are_fitted_on_enter() {
        let mut a = with_points(&["0,0,0", "4,0,0"]);
        a.scene.selected.clear();
        a.sync();
        let names = [0, 1].map(|k| a.scene.doc.objects[k].id_string()).into();
        typed(&mut a, "LineThroughPt\n");
        a.shapec_pick_curves_for_test(names);
        typed(&mut a, "\n");
        assert_eq!(ends(&line_of(&a, 2)), [[0.0, 0.0, 0.0], [4.0, 0.0, 0.0]]);
    }

    #[test]
    fn refusals_name_the_reason_and_add_nothing() {
        let refused = |a: &mut App, why: &str| {
            let n = a.scene.doc.objects.len();
            typed(a, "LineThroughPt\n");
            assert!(said(a, why), "{why}: {:?}", a.hud.cmd.transcript());
            assert_eq!(a.scene.doc.objects.len(), n, "{why}");
        };
        let two = "at least two distinct point objects are required";
        refused(&mut with_points(&["1,1,1"]), two);
        refused(&mut with_points(&["1,1,1", "1,1,1"]), two);
        refused(
            &mut with_points(&["1,1,1", "1.00000000000001,1,1"]),
            "all points coincide",
        );
        refused(
            &mut with_points(&["0,0,0", "1,0,0", "1,1,0", "0,1,0"]),
            "no dominant direction",
        );
        let mut a = with_points(&["0,0,0", "1,0,0"]);
        typed(&mut a, "Line\n0,5,0\n1,5,0\n");
        a.scene.selected = vec![0, 1, 2];
        a.sync();
        refused(&mut a, "is not a point object; nothing changed");
    }

    #[test]
    fn control_points_and_mesh_vertices_are_refused_as_not_implemented() {
        let mut a = with_points(&["0,0,0", "1,0,0"]);
        typed(&mut a, "Line\n0,5,0\n1,5,0\n");
        typed(
            &mut a,
            "MeshBox\nXCount=2\nYCount=3\nZCount=4\n0,0,0\n2,3,0\n4\n",
        );
        a.scene.selected = vec![2];
        a.sync();
        typed(&mut a, "PointsOn\n");
        a.scene.selected.clear();
        a.sel_points = vec![(a.scene.doc.objects[2].id, 0)];
        typed(&mut a, "LineThroughPt\n");
        assert!(
            said(
                &a,
                "control points are not implemented yet; nothing changed"
            ),
            "{:?}",
            a.hud.cmd.transcript()
        );
        a.sel_points.clear();
        a.scene.selected = vec![0, 1, 3];
        a.sync();
        typed(&mut a, "LineThroughPt\n");
        assert!(
            said(&a, "mesh vertices are not implemented yet; nothing changed"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(a.scene.doc.objects.len(), 4);
    }

    #[test]
    fn save_and_reload_keep_the_end_points() {
        let dir = std::env::temp_dir().join(format!("nw-linethroughpt-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut a = with_points(&["0,0,0", "1,0.1,0", "2,-0.1,0", "3,0,0"]);
        typed(&mut a, "LineThroughPt\n");
        let want = ends(&line_of(&a, 4));
        for file in ["model.narwhal", "model.3dm"] {
            let path = dir.join(file);
            typed(&mut a, &format!("SaveAs {}\n", path.display()));
            let mut b = app();
            b.request_file(path);
            assert_eq!(b.scene.doc.objects.len(), 5, "{file}");
            assert_eq!(ends(&line_of(&b, 4)), want, "{file}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_curve_menu_row_is_runnable() {
        use narwhal_host_chrome::content::MenuRow;
        fn after(rows: &[MenuRow]) -> Option<bool> {
            let command = |r: &MenuRow| match r {
                MenuRow::Item {
                    command: Some(c),
                    enabled,
                    ..
                } => Some((c.clone(), *enabled)),
                _ => None,
            };
            for pair in rows.windows(2) {
                if let (Some((a, _)), Some((b, enabled))) = (command(&pair[0]), command(&pair[1])) {
                    if a == "curvethroughpt" && b == "linethroughpt" {
                        return Some(enabled);
                    }
                }
            }
            rows.iter().find_map(|r| match r {
                MenuRow::Submenu { rows, .. } => after(rows),
                _ => None,
            })
        }
        let mut a = app();
        a.width = 1280;
        a.enable_chrome().unwrap();
        a.resize(1280, 800);
        let menus = a.hud.chrome.as_ref().unwrap().menus().to_vec();
        let curve = &menus.iter().find(|(n, _)| n == "Curve").unwrap().1;
        assert_eq!(after(curve), Some(true));
        a.run_chrome_command("linethroughpt");
        assert!(
            said(&a, "Select point objects to fit a line through"),
            "{:?}",
            a.hud.cmd.transcript()
        );
    }
}
