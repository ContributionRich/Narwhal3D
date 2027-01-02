// SPDX-License-Identifier: GPL-3.0-or-later
//! PointCloudSection (#96): polylines, or the points themselves, where planes through
//! picked lines pass through points and point clouds
//! (`narwhal_pure_core::point_contour::section`), ONE Undo step for the whole run.
//!
//! OURS (flagged): the line prompts are Section's, the plane of each line goes on past its
//! ends and is perpendicular to the construction plane; the options, their defaults and the
//! rule that closes a curve are PointCloudContour's; `Output` (Curves, Points, Both) and the
//! wording. A curve fitted smoothly through the points is not built yet, as there.
use super::exactcmds::{quiet, typed_point, Running};
use super::pc_contour::polyline;
use super::{App, Changed};
use crate::document::Geometry;
use crate::tess::P3;
use narwhal_host_document as hd;
use narwhal_pure_core::coords_message::py_format_g;
use narwhal_pure_core::point_contour::section;

const NAME: &str = "PointCloudSection";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Output {
    #[default]
    Curves,
    Points,
    Both,
}

const OUTPUTS: [(&str, Output); 3] = [
    ("Curves", Output::Curves),
    ("Points", Output::Points),
    ("Both", Output::Both),
];

impl Output {
    fn name(self) -> &'static str {
        OUTPUTS[self as usize].0
    }

    /// The output named `text`; the next one without a name.
    pub(super) fn pick(self, text: Option<&str>) -> Option<Self> {
        match text {
            Some(t) => OUTPUTS
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case(t))
                .map(|(_, o)| *o),
            None => Some(OUTPUTS[(self as usize + 1) % OUTPUTS.len()].1),
        }
    }
}

pub(super) fn start_prompt(r: &Running) -> String {
    format!(
        "Start of section. Press Enter when done ( MaxDistanceToPlane={}  \
         MinDistanceBetweenPoints={}  Output={} ):",
        py_format_g(r.slab),
        py_format_g(r.min_gap),
        r.pc_output.name()
    )
}

fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

impl App {
    /// The points of the objects `set` and how many of them are something else; refused
    /// when there is no point.
    pub(super) fn pc_section_points(&self, set: &[hd::Id]) -> Result<(Vec<P3>, usize), String> {
        let mut points = Vec::new();
        let mut others = 0;
        for id in set {
            match self.geometry_of(*id) {
                Some(Geometry::Point(p)) => points.push(p),
                Some(Geometry::Points(p)) => points.extend(p),
                _ => others += 1,
            }
        }
        if points.is_empty() {
            return Err(format!("{NAME}: no points or point clouds selected"));
        }
        Ok((points, others))
    }

    /// A line prompt: a point, an option, or Enter (runs the picked lines; none cancels).
    pub(super) fn pc_section_input(&mut self, text: &str) -> Changed {
        if text.is_empty() {
            if self.exc.as_ref().is_none_or(|r| r.lines.is_empty()) {
                return self.exc_cancel();
            }
            return self.pc_section_run();
        }
        match typed_point(text) {
            Some(p) => self.exc_point(p),
            None => self.pc_contour_option(text),
        }
    }

    fn pc_section_run(&mut self) -> Changed {
        let Some(r) = self.exc.as_ref() else {
            return quiet();
        };
        let (lines, output) = (r.lines.clone(), r.pc_output);
        let (slab, gap) = (r.slab, r.min_gap);
        let (points, others) = match self.pc_section_points(&r.set) {
            Ok(p) => p,
            Err(e) => return self.exc_end(e, false),
        };
        let mut made = Vec::new();
        let mut notes = Vec::new();
        let (mut curves, mut closed, mut clouds) = (0, 0, 0);
        for (k, &(a, _, n)) in lines.iter().enumerate() {
            let s = match section(&points, a, n, slab, gap) {
                Ok(s) => s,
                Err(e) => return self.exc_end(format!("{NAME}: {e}"), false),
            };
            if s.samples.is_empty() {
                notes.push(format!(
                    "line {} has no points within MaxDistanceToPlane",
                    k + 1
                ));
                continue;
            }
            if output != Output::Points {
                if s.chains.is_empty() {
                    notes.push(format!("line {} has too few points for a curve", k + 1));
                }
                for (p, c) in &s.chains {
                    curves += 1;
                    closed += usize::from(*c);
                    made.push(super::effects_curves::nurbs(&polyline(p, *c)));
                }
            }
            if output != Output::Curves {
                clouds += 1;
                made.push(super::effects_curves::Made::of(Geometry::Points(s.samples)));
            }
        }
        if others > 0 {
            notes.push(format!("{others} object(s) that are not points ignored"));
        }
        let mut what = Vec::new();
        if made.is_empty() {
            what.push("nothing created".to_string());
        }
        if curves > 0 {
            what.push(format!(
                "created {} ({closed} closed)",
                count(curves, "polyline")
            ));
        }
        if clouds > 0 {
            let verb = if curves > 0 { "" } else { "created " };
            what.push(format!("{verb}{}", count(clouds, "point cloud")));
        }
        let mut msg = format!("{NAME}: {}", what.join(" and "));
        for n in notes {
            msg.push_str(&format!("; {n}"));
        }
        if made.is_empty() {
            return self.exc_end(msg, false);
        }
        let result = made
            .into_iter()
            .collect::<Result<Vec<_>, String>>()
            .and_then(|m| self.commit_exact(NAME, &[], m, None, Vec::new()));
        match result {
            Ok(_) => self.exc_end(msg, true),
            Err(e) => self.exc_end(format!("{NAME}: {e}"), false),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::app::tests::{app, typed};
    use crate::app::App;
    use crate::document::Geometry;
    use crate::tess::P3;

    fn said(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    fn undos(a: &App) -> usize {
        let h = a.history.authority.as_ref();
        h.map_or(0, |h| h.doc.undo_count())
    }

    /// A ring of 40 points of radius 3 standing in the plane y = 0 (each point 0.03 off it,
    /// on alternating sides), and a row of 5 points along Z at (20, 7).
    fn cloud() -> App {
        let mut a = app();
        let mut p: Vec<P3> = (0..40)
            .map(|i| {
                let t = i as f64 * std::f64::consts::TAU / 40.0;
                let off = if i % 2 == 0 { 0.03 } else { -0.03 };
                [3.0 * t.cos(), off, 3.0 * t.sin()]
            })
            .collect();
        p.extend((0..5).map(|k| [20.0, 7.0, k as f64]));
        a.history
            .add(&mut a.scene.doc, Geometry::Points(p))
            .unwrap();
        a.scene.rebuild();
        a.scene.selected = vec![0];
        a
    }

    /// The points of the polylines made, and of the clouds made.
    fn made(a: &App) -> (Vec<Vec<P3>>, Vec<Vec<P3>>) {
        let (mut curves, mut clouds) = (Vec::new(), Vec::new());
        for o in &a.scene.doc.objects[1..] {
            match &o.geometry {
                Geometry::Curve(c) => {
                    assert_eq!(c.order, 2);
                    curves.push(c.cvs.chunks(4).map(|q| [q[0], q[1], q[2]]).collect());
                }
                Geometry::Points(p) => clouds.push(p.clone()),
                g => panic!("{g:?}"),
            }
        }
        (curves, clouds)
    }

    /// Two lines at once: each plane takes its own points, moved exactly into it, and ONE
    /// Undo removes everything. The line's length does not matter.
    #[test]
    fn each_line_gives_the_polyline_in_its_plane() {
        let mut a = cloud();
        let before = undos(&a);
        typed(&mut a, "PointCloudSection\n");
        assert_eq!(
            a.prompt(),
            "Start of section. Press Enter when done ( MaxDistanceToPlane=0.1  \
             MinDistanceBetweenPoints=0  Output=Curves ):"
        );
        typed(&mut a, "0,0,0\n");
        assert!(a.prompt().starts_with("End of section"), "{}", a.prompt());
        let wires = a.section_preview([1.0, 0.0, 0.0]).unwrap();
        assert_eq!(wires, vec![vec![[0.0; 3], [1.0, 0.0, 0.0]]]);
        typed(&mut a, "1,0,0\n20,0,0\n20,1,0\n\n");
        assert_eq!(
            said(&a),
            "PointCloudSection: created 2 polylines (1 closed)"
        );
        let (curves, clouds) = made(&a);
        assert!(clouds.is_empty());
        assert_eq!((curves[0].len(), curves[1].len()), (41, 5));
        assert_eq!(curves[0][0], curves[0][40]);
        for p in &curves[0] {
            assert_eq!(p[1], 0.0, "exactly in the plane");
            assert!((p[0].hypot(p[2]) - 3.0).abs() < 1e-12);
        }
        assert!(curves[1].iter().all(|p| p[0] == 20.0 && p[1] == 7.0));
        assert_eq!(undos(&a), before + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
    }

    #[test]
    fn output_gives_the_points_of_each_plane() {
        let mut a = cloud();
        typed(&mut a, "PointCloudSection\nOutput=Points\n0,0,0\n1,0,0\n\n");
        assert_eq!(said(&a), "PointCloudSection: created 1 point cloud");
        let (curves, clouds) = made(&a);
        assert!(curves.is_empty());
        assert_eq!(clouds[0].len(), 40);
        assert!(clouds[0].iter().all(|p| p[1] == 0.0));
        let mut a = cloud();
        // A bare Output goes on to the next one.
        typed(&mut a, "PointCloudSection\nOutput\nOutput\n");
        assert!(a.prompt().contains("Output=Both"), "{}", a.prompt());
        typed(&mut a, "0,0,0\n1,0,0\n20,0,0\n20,1,0\n\n");
        assert_eq!(
            said(&a),
            "PointCloudSection: created 2 polylines (1 closed) and 2 point clouds"
        );
        let (curves, clouds) = made(&a);
        assert_eq!((curves.len(), clouds.len()), (2, 2));
        assert_eq!(clouds[1].len(), 5);
    }

    #[test]
    fn the_distances_choose_the_points() {
        // 0.03 is outside a slab of 0.02.
        let mut a = cloud();
        typed(
            &mut a,
            "PointCloudSection\nMaxDistanceToPlane=0.02\n0,0,0\n1,0,0\n20,0,0\n20,1,0\n\n",
        );
        assert_eq!(
            said(&a),
            "PointCloudSection: created 1 polyline (0 closed); line 1 has no points within \
             MaxDistanceToPlane"
        );
        // Neighbours on the ring are 0.47 apart: every other one stays.
        let mut a = cloud();
        typed(
            &mut a,
            "PointCloudSection\nMinDistanceBetweenPoints=0.6\n0,0,0\n1,0,0\n\n",
        );
        assert_eq!(made(&a).0[0].len(), 21);
        // One lone point makes no curve, but is a point in the plane.
        let lines = "MinDistanceBetweenPoints=100\n0,0,0\n1,0,0\n\n";
        let mut a = cloud();
        let before = undos(&a);
        typed(&mut a, &format!("PointCloudSection\n{lines}"));
        assert_eq!(
            said(&a),
            "PointCloudSection: nothing created; line 1 has too few points for a curve"
        );
        assert_eq!((a.scene.doc.objects.len(), undos(&a)), (1, before));
        typed(
            &mut a,
            &format!("PointCloudSection\nOutput=Points\n{lines}"),
        );
        assert_eq!(made(&a).1[0].len(), 1);
    }

    #[test]
    fn wrong_answers_are_refused_and_asked_again() {
        let mut a = cloud();
        typed(&mut a, "PointCloudSection\n");
        for (text, says) in [
            ("MaxDistanceToPlane=0", "needs a number above 0"),
            ("MinDistanceBetweenPoints=-1", "needs a number, 0 or above"),
            ("Output=Mesh", "Output must be Curves, Points or Both"),
            (
                "CreateSmoothCurves=Yes",
                "CreateSmoothCurves is not implemented yet; the sections are polylines",
            ),
            ("Range=Yes", "Range=Yes is not a point or an option"),
        ] {
            typed(&mut a, &format!("{text}\n"));
            let m = said(&a);
            assert!(m.starts_with("PointCloudSection: "), "{m}");
            assert!(m.contains(says), "{text}: {m}");
            assert!(a.prompt().starts_with("Start of section"), "{text}");
        }
        typed(&mut a, "1,1,0\n1,1,5\n");
        assert!(
            said(&a).starts_with("PointCloudSection: the section line must not be"),
            "{}",
            said(&a)
        );
        assert!(a.prompt().starts_with("End of section"));
        // Enter without a line cancels.
        let mut a = cloud();
        typed(&mut a, "PointCloudSection\n\n");
        assert!(a.exc.is_none());
        assert_eq!(said(&a), "PointCloudSection cancelled");
        assert_eq!(a.scene.doc.objects.len(), 1);
    }

    /// Objects without points are refused before any line is asked for, selected before or
    /// in the command; beside points they are counted and left alone.
    #[test]
    fn objects_that_are_not_points() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n1,0,0\n");
        a.scene.selected = vec![0];
        let none = "PointCloudSection: no points or point clouds selected";
        typed(&mut a, "PointCloudSection\n");
        assert_eq!(said(&a), none);
        assert!(a.exc.is_none());
        a.scene.selected.clear();
        typed(&mut a, "PointCloudSection\n");
        assert!(
            a.prompt().starts_with("Select points or point clouds for"),
            "{}",
            a.prompt()
        );
        a.scene.selected = vec![0];
        typed(&mut a, "\n");
        assert_eq!(said(&a), none);
        assert!(a.exc.is_none());
        typed(&mut a, "Point\n2,0,0\nPoint\n3,0,0\n");
        a.scene.selected = vec![0, 1, 2];
        typed(&mut a, "PointCloudSection\n0,0,0\n1,0,0\n\n");
        assert_eq!(
            said(&a),
            "PointCloudSection: created 1 polyline (0 closed); 1 object(s) that are not \
             points ignored"
        );
        assert_eq!(a.scene.doc.objects.len(), 4);
    }

    /// The plane stands upright on the construction plane, not on the world's.
    #[test]
    fn the_plane_follows_the_construction_plane() {
        let mut a = cloud();
        // The Front plane: its axis is world Y, so a line along world X cuts at z = 1.
        typed(&mut a, "CPlane\nWorld\nFront\n");
        a.scene.selected = vec![0];
        typed(&mut a, "PointCloudSection\nOutput=Points\n");
        a.exc_point([0.0, 0.0, 1.0]);
        a.exc_point([5.0, 0.0, 1.0]);
        typed(&mut a, "MaxDistanceToPlane=0.2\n\n");
        let (_, clouds) = made(&a);
        assert!(!clouds.is_empty(), "{}", said(&a));
        assert!(clouds[0].iter().all(|p| p[2] == 1.0), "{:?}", clouds[0]);
        // Two ring points near z = 1 on each side (0.93, 1.36...) and the row's z = 1.
        assert!(clouds[0].contains(&[20.0, 7.0, 1.0]));
    }

    /// Its own row under Curve > Derive and Extract is enabled and starts it.
    #[test]
    fn point_cloud_section_is_on_the_curve_menu() {
        use narwhal_host_chrome::content::MenuRow;
        let mut a = app();
        a.width = 1280;
        a.enable_chrome().unwrap();
        a.resize(1280, 800);
        let menus = a.hud.chrome.as_ref().unwrap().menus();
        let (_, curve) = menus.iter().find(|(name, _)| name == "Curve").unwrap();
        let derive = curve.iter().find_map(|row| match row {
            MenuRow::Submenu { label, rows, .. } if label == "Derive and Extract" => Some(rows),
            _ => None,
        });
        let row = derive.unwrap().iter().find_map(|row| match row {
            MenuRow::Item {
                label,
                command: Some(command),
                enabled,
                ..
            } if command == "pointcloudsection" => Some((label.clone(), *enabled)),
            _ => None,
        });
        assert_eq!(row, Some(("Section Through Points".to_string(), true)));
        a.run_chrome_command("pointcloudsection");
        assert!(
            a.prompt().starts_with("Select points or point clouds for"),
            "{}",
            a.prompt()
        );
    }
}
