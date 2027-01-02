// SPDX-License-Identifier: GPL-3.0-or-later
//! PointCloudContour (#1930): polylines where parallel planes pass through points and point
//! clouds (`narwhal_pure_core::point_contour`), ONE Undo step for every curve.
//!
//! MEASURED (help, PointCloudContour): select points or point clouds, pick the base point,
//! pick the direction perpendicular to the contour planes, give the distance; Range; the
//! options Maximum distance to plane and Minimum distance between points.
//! OURS (flagged): the steps and prompts are Contour's; MaxDistanceToPlane defaults to
//! [`DEFAULT_SLAB`] and MinDistanceBetweenPoints to 0; "Create smooth curves" is not
//! implemented (the curves are polylines through the samples, and say so); a curve closes by
//! the rule in `point_contour`.
use super::exactcmds::{quiet, Kind, Running};
use super::{App, Changed};
use crate::document::{Geometry, NurbsCurve};
use crate::tess::P3;
use narwhal_host_document as hd;
use narwhal_pure_core::coords_message::py_format_g;
use narwhal_pure_core::point_contour::{contours, Request};

/// OURS: MaxDistanceToPlane until another one is typed.
pub(super) const DEFAULT_SLAB: f64 = 0.1;

pub(super) fn base_prompt(r: &Running) -> String {
    format!(
        "Base point for contours ( MaxDistanceToPlane={}  MinDistanceBetweenPoints={}  \
         Range={} ):",
        py_format_g(r.slab),
        py_format_g(r.min_gap),
        if r.range { "Yes" } else { "No" }
    )
}

pub(super) fn polyline(p: &[P3], closed: bool) -> NurbsCurve {
    let mut pts = p.to_vec();
    if closed {
        pts.push(p[0]);
    }
    NurbsCurve {
        order: 2,
        knots: (0..pts.len()).map(|i| i as f64).collect(),
        cvs: pts.iter().flat_map(|q| [q[0], q[1], q[2], 1.0]).collect(),
        rational: false,
    }
}

impl App {
    /// An option typed at the base point prompt, or at PointCloudSection's line prompts.
    pub(super) fn pc_contour_option(&mut self, text: &str) -> Changed {
        let (opt, val) = match text.split_once('=') {
            Some((o, v)) => (o.trim(), Some(v.trim())),
            None => (text.trim(), None),
        };
        let number = |v: Option<&str>| {
            v.and_then(|v| v.parse::<f64>().ok())
                .filter(|x| x.is_finite())
        };
        let Some(r) = self.exc.as_mut() else {
            return Changed::default();
        };
        let (name, sections) = (r.kind.name(), r.kind == Kind::PointCloudSection);
        let e = if opt.eq_ignore_ascii_case("MaxDistanceToPlane") {
            match number(val) {
                Some(x) if x > 0.0 => {
                    r.slab = x;
                    None
                }
                _ => Some("MaxDistanceToPlane needs a number above 0".to_string()),
            }
        } else if opt.eq_ignore_ascii_case("MinDistanceBetweenPoints") {
            match number(val) {
                Some(x) if x >= 0.0 => {
                    r.min_gap = x;
                    None
                }
                _ => Some("MinDistanceBetweenPoints needs a number, 0 or above".to_string()),
            }
        } else if ["CreateSmoothCurves", "FittingTolerance"]
            .iter()
            .any(|o| o.eq_ignore_ascii_case(opt))
        {
            let what = if sections { "sections" } else { "contours" };
            Some(format!(
                "{opt} is not implemented yet; the {what} are polylines"
            ))
        } else if sections && opt.eq_ignore_ascii_case("Output") {
            match r.pc_output.pick(val) {
                Some(o) => {
                    r.pc_output = o;
                    None
                }
                None => Some("Output must be Curves, Points or Both".to_string()),
            }
        } else if sections {
            Some(format!("{text} is not a point or an option"))
        } else {
            Some(format!("{text} is not a point"))
        };
        match e {
            Some(e) => self.exc_say(format!("{name}: {e}")),
            None => {
                self.sync();
                quiet()
            }
        }
    }

    /// The contours of the points in `set`, ONE Undo record.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn pc_contour_run(
        &mut self,
        set: &[hd::Id],
        base: P3,
        normal: P3,
        distance: f64,
        range: Option<f64>,
        slab: f64,
        min_gap: f64,
    ) -> Changed {
        const NAME: &str = "PointCloudContour";
        let mut points = Vec::new();
        let mut others = 0usize;
        for id in set {
            match self.geometry_of(*id) {
                Some(Geometry::Point(p)) => points.push(p),
                Some(Geometry::Points(p)) => points.extend(p),
                _ => others += 1,
            }
        }
        if points.is_empty() {
            return self.exc_end(format!("{NAME}: no points or point clouds selected"), false);
        }
        let request = Request {
            base,
            normal,
            distance,
            range,
            max_to_plane: slab,
            min_between: min_gap,
        };
        let made = match contours(&points, &request) {
            Ok(c) => c,
            Err(e) => return self.exc_end(format!("{NAME}: {e}. Nothing was created."), false),
        };
        if made.is_empty() {
            return self.exc_end(
                format!("{NAME}: no contour plane has points within MaxDistanceToPlane"),
                false,
            );
        }
        let closed = made.iter().filter(|c| c.closed).count();
        let curves: Result<Vec<_>, String> = made
            .iter()
            .map(|c| super::effects_curves::nurbs(&polyline(&c.points, c.closed)))
            .collect();
        let result = curves.and_then(|m| self.commit_exact(NAME, &[], m, None, Vec::new()));
        let mut msg = match result {
            Ok(names) => format!(
                "{NAME}: created {} polyline{} ({closed} closed) through the points",
                names.len(),
                if names.len() == 1 { "" } else { "s" }
            ),
            Err(e) => return self.exc_end(format!("{NAME}: {e}"), false),
        };
        if others > 0 {
            msg.push_str(&format!("; {others} object(s) that are not points ignored"));
        }
        self.exc_end(msg, true)
    }
}

#[cfg(test)]
mod tests {
    use crate::app::tests::{app, typed};
    use crate::app::App;
    use crate::document::Geometry;

    fn said(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    fn undos(a: &App) -> usize {
        a.history
            .authority
            .as_ref()
            .map_or(0, |h| h.doc.undo_count())
    }

    /// A point cloud of 3 rings of 40 points on the cylinder of radius 5 about Z, at
    /// z = 0.02, 1.02 and 3.02 (nothing near z = 2).
    fn cloud(a: &mut App) {
        let mut p = Vec::new();
        for z in [0.02, 1.02, 3.02] {
            for i in 0..40 {
                let t = i as f64 * std::f64::consts::TAU / 40.0;
                p.push([5.0 * t.cos(), 5.0 * t.sin(), z]);
            }
        }
        a.history
            .add(&mut a.scene.doc, Geometry::Points(p))
            .unwrap();
        a.scene.rebuild();
    }

    /// Acceptance: one closed polyline per plane that has points, each exactly in its plane
    /// and on radius 5; the empty plane at z = 2 makes nothing; ONE Undo removes them all.
    #[test]
    fn rings_of_a_cloud_give_closed_planar_polylines() {
        let mut a = app();
        cloud(&mut a);
        let before = undos(&a);
        a.scene.selected = vec![0];
        typed(&mut a, "PointCloudContour\n");
        let ask = a.prompt();
        assert!(ask.contains("MaxDistanceToPlane=0.1"), "{ask}");
        typed(&mut a, "MaxDistanceToPlane=0.05\n");
        typed(&mut a, "CreateSmoothCurves=Yes\n");
        assert!(said(&a).contains("not implemented yet"), "{}", said(&a));
        typed(&mut a, "0,0,0\n0,0,1\n1\n");
        assert_eq!(
            said(&a),
            "PointCloudContour: created 3 polylines (3 closed) through the points"
        );
        assert_eq!(a.scene.doc.objects.len(), 4);
        let mut heights = Vec::new();
        for o in &a.scene.doc.objects[1..] {
            let Geometry::Curve(c) = &o.geometry else {
                panic!("{:?}", o.geometry)
            };
            let p: Vec<[f64; 3]> = c.cvs.chunks(4).map(|q| [q[0], q[1], q[2]]).collect();
            assert_eq!(p.len(), 41);
            assert_eq!(p[0], p[40], "closed");
            for q in &p {
                assert_eq!(q[2], p[0][2], "in its plane");
                assert!(((q[0] * q[0] + q[1] * q[1]).sqrt() - 5.0).abs() < 1e-9);
            }
            heights.push(p[0][2]);
        }
        heights.sort_by(f64::total_cmp);
        assert_eq!(heights, vec![0.0, 1.0, 3.0]);
        assert_eq!(undos(&a), before + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
    }

    #[test]
    fn what_is_not_a_point_gives_nothing() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n1,0,0\n");
        a.scene.selected = vec![0];
        typed(&mut a, "PointCloudContour\n0,0,0\n0,0,1\n1\n");
        assert_eq!(
            said(&a),
            "PointCloudContour: no points or point clouds selected"
        );
        assert_eq!(a.scene.doc.objects.len(), 1);
    }
}
