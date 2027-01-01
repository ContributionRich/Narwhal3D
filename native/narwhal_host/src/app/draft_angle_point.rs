//! SPDX-License-Identifier: GPL-3.0-or-later
//! DraftAnglePoint (#1900): a point object where a surface reaches a draft angle to the
//! pull direction, solved on the exact OCCT surface (geometry_core `draft_angle_point_v1`:
//! Newton steps with the exact normal from the foot of the pick; the point is the surface's
//! own and its angle the asked one within 1e-10 degrees). The draft angle is the one
//! DraftAngleAnalysis colours: asin(outward normal . pull direction). ONE Undo step.
//!
//! MEASURED (help, DraftAngleAnalysis page): "Select a surface near the draft point";
//! options Angle, PullDirection and Edge (restricts the point to an edge).
//! OURS: Angle defaults to 5 degrees and is kept for the session; PullDirection defaults to
//! the active CPlane's Z axis (`PullDirection=x,y,z` sets one, `PullDirection=CPlaneZ` goes
//! back); Edge=Yes is not implemented yet and says so; an object chosen by name or
//! preselected asks for the point near which to look; the wording.
use super::*;
use narwhal_pure_core::coords_message::py_format_g;

const NAME: &str = "DraftAnglePoint";

#[derive(Clone, Copy)]
pub(super) struct Session {
    angle: f64,
    /// The typed pull direction; None: the CPlane Z axis.
    pull: Option<P3>,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            angle: 5.0,
            pull: None,
        }
    }
}

impl Session {
    pub(super) fn options(&self) -> Vec<String> {
        let pull = match self.pull {
            Some(p) => p.map(py_format_g).join(","),
            None => "CPlaneZ".into(),
        };
        vec![
            format!("Angle={}", py_format_g(self.angle)),
            format!("PullDirection={pull}"),
            "Edge=No".into(),
        ]
    }

    pub(super) fn set(&mut self, option: &str, value: Option<String>) -> Result<(), String> {
        let value = value.unwrap_or_default();
        match option {
            "Angle" => match value.parse::<f64>() {
                Ok(a) if a.is_finite() && a.abs() < 90.0 => self.angle = a,
                _ => {
                    return Err(format!(
                        "{NAME}: type Angle=<degrees above -90 and below 90>"
                    ))
                }
            },
            "PullDirection" if value.eq_ignore_ascii_case("CPlaneZ") => self.pull = None,
            "PullDirection" => {
                let v: Vec<f64> = value
                    .split(',')
                    .filter_map(|c| c.trim().parse().ok())
                    .collect();
                match v[..] {
                    [x, y, z] if (x * x + y * y + z * z).sqrt() > 1e-12 => {
                        let n = (x * x + y * y + z * z).sqrt();
                        self.pull = Some([x / n, y / n, z / n]);
                    }
                    _ => return Err(format!("{NAME}: type PullDirection=x,y,z or CPlaneZ")),
                }
            }
            _ if value.eq_ignore_ascii_case("No") || value.is_empty() && option != "Edge" => {}
            _ => return Err(format!("{NAME}: Edge=Yes is not implemented yet")),
        }
        Ok(())
    }

    pub(super) fn prompt(chosen: bool) -> &'static str {
        if chosen {
            "Point near the draft point:"
        } else {
            "Select a surface near the draft point:"
        }
    }
}

impl App {
    /// The object named or preselected: the point near which to look is asked next.
    pub(super) fn draft_pt_objects(&mut self, ids: &[hd::Id]) -> Changed {
        let [id] = *ids else {
            return self.curve_tool_say(format!("{NAME}: select one surface"), false);
        };
        if let Err(e) = self.draft_pt_shape(id) {
            let name = self.label_of(id);
            return self.curve_tool_say(format!("{NAME}: '{name}' {e}"), false);
        }
        self.scene.selected.clear();
        self.crv_tool.as_mut().expect("running").first = Some(id);
        self.ask_curve_tool();
        quiet()
    }

    fn draft_pt_shape(&self, id: hd::Id) -> Result<std::sync::Arc<[u8]>, String> {
        match self.geometry_of(id) {
            Some(Geometry::Solid(_) | Geometry::Brep { .. }) => self.exact_shape(id),
            Some(Geometry::Mesh { .. }) => Err("is a mesh; meshes are not implemented yet".into()),
            None => Err("is gone".into()),
            _ => Err("is not a surface or polysurface".into()),
        }
    }

    /// A click: on the surface, which is chosen by it when none is yet.
    pub(super) fn draft_pt_click(&mut self, x: f64, y: f64) -> Changed {
        let chosen = self.crv_tool.as_ref().expect("running").first;
        let Some(k) = self.pick_object(x, y) else {
            return Changed::default();
        };
        let id = hd::Id(self.scene.doc.objects[k as usize].id);
        if chosen.is_some_and(|c| c != id) {
            return quiet();
        }
        let Some(cam) = self.view_camera(x, y).copied() else {
            return Changed::default();
        };
        match crate::pick::pick_face(&cam, &self.scene.shaded, x, y) {
            Some((owner, far)) if owner == k => {
                let (o, d) = cam.ray(x, y);
                self.draft_pt_solve(id, std::array::from_fn(|c| o[c] + far * d[c]))
            }
            _ => self.curve_tool_say(format!("{NAME}: pick on the face of a surface"), false),
        }
    }

    /// The point near `q` on object `id`, added; or why not (the command goes on).
    pub(super) fn draft_pt_solve(&mut self, id: hd::Id, q: P3) -> Changed {
        let bytes = match self.draft_pt_shape(id) {
            Ok(b) => b,
            Err(e) => {
                let name = self.label_of(id);
                return self.curve_tool_say(format!("{NAME}: '{name}' {e}"), false);
            }
        };
        let s = self.crv_tool.as_ref().expect("running").draft_pt;
        let pull = s.pull.unwrap_or(self.scene.camera().cplane[3]);
        let p = match crate::exact::draft_angle_point(&bytes, q, pull, s.angle) {
            Ok((p, _)) => p,
            Err(e) => return self.curve_tool_say(format!("{NAME}: {e}"), false),
        };
        if let Err(e) = self.add_named("Point", vec![Geometry::Point(p)], vec![None]) {
            return self.curve_tool_end(format!("{NAME}: {e}"), false);
        }
        let at = p.map(py_format_g).join(", ");
        let angle = py_format_g(s.angle);
        self.curve_tool_end(format!("{NAME}: point at {at} (draft angle {angle})"), true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    /// The options are typed and kept; bad values and Edge=Yes are refused by name.
    #[test]
    fn options_are_set_or_refused_by_name() {
        let mut a = app();
        typed(&mut a, "DraftAnglePoint\n");
        assert_eq!(
            a.prompt(),
            "Select a surface near the draft point ( Angle=5  PullDirection=CPlaneZ  Edge=No ):"
        );
        typed(&mut a, "Angle=3\nPullDirection=0,0,2\n");
        assert!(
            a.prompt().contains("Angle=3  PullDirection=0,0,1 "),
            "{}",
            a.prompt()
        );
        for (bad, why) in [
            ("Angle=90", "type Angle="),
            ("PullDirection=0,0,0", "type PullDirection="),
            ("Edge=Yes", "Edge=Yes is not implemented yet"),
        ] {
            typed(&mut a, &format!("{bad}\n"));
            assert!(last(&a).contains(why), "{bad}: {}", last(&a));
        }
        assert!(
            a.prompt().contains("Angle=3  PullDirection=0,0,1 "),
            "{}",
            a.prompt()
        );
        typed(&mut a, "PullDirection=CPlaneZ\n");
        assert!(
            a.prompt().contains("PullDirection=CPlaneZ"),
            "{}",
            a.prompt()
        );
    }

    /// A curve is not a surface.
    #[test]
    fn a_curve_is_refused_by_name() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n5,0,0\n");
        a.scene.selected = vec![0];
        typed(&mut a, "DraftAnglePoint\n");
        assert!(
            last(&a).ends_with("is not a surface or polysurface"),
            "{}",
            last(&a)
        );
    }

    #[cfg(feature = "exact")]
    mod exact {
        use super::*;

        extern "C" {
            fn narwhal_geometry_core_kernel_cmds_fixture_v1(
                kind: u32,
                size: f64,
                output: *mut u8,
                capacity: usize,
            ) -> i64;
        }

        /// The kernel's test shape `kind` (1 the 5 degree cone, 2 the sphere r 2), selected.
        fn with(kind: u32) -> App {
            let call = |o: *mut u8, c: usize| unsafe {
                narwhal_geometry_core_kernel_cmds_fixture_v1(kind, 0.0, o, c)
            };
            let n = call(std::ptr::null_mut(), 0);
            let mut b = vec![0u8; n as usize];
            assert_eq!(call(b.as_mut_ptr(), b.len()), n);
            let mut a = app();
            a.ensure_authority().unwrap();
            let g = Geometry::Solid(crate::exact::Source::Master(b));
            a.history.add(&mut a.scene.doc, g).unwrap();
            a.scene.rebuild();
            a.sync();
            a.scene.selected = vec![0];
            a
        }

        fn undos(a: &App) -> usize {
            a.history.authority.as_ref().unwrap().doc.undo_count()
        }

        fn added(a: &App) -> P3 {
            match a.scene.doc.objects.last().map(|o| &o.geometry) {
                Some(Geometry::Point(p)) => *p,
                g => panic!("no point: {g:?}"),
            }
        }

        /// Acceptance: on a cone with a 5 degree side, Angle=5 gives a point on the side,
        /// in one Undo step.
        #[test]
        fn a_five_degree_cone_gives_a_point_on_its_side() {
            let mut a = with(1);
            let before = undos(&a);
            typed(&mut a, "DraftAnglePoint\n");
            assert_eq!(
                a.prompt(),
                "Point near the draft point ( Angle=5  PullDirection=CPlaneZ  Edge=No ):"
            );
            typed(&mut a, "3.2,0,1\n");
            assert!(
                last(&a).starts_with("DraftAnglePoint: point at "),
                "{}",
                last(&a)
            );
            let p = added(&a);
            let radius = 3.0 - p[2] * 5f64.to_radians().tan();
            let tolerance = a.model_tolerance();
            assert!(
                ((p[0] * p[0] + p[1] * p[1]).sqrt() - radius).abs() < tolerance,
                "{p:?}"
            );
            assert!(p[2] > 0.0 && p[2] < 4.0, "{p:?}");
            assert_eq!(undos(&a), before + 1);
            typed(&mut a, "Undo\n");
            assert!(!matches!(
                a.scene.doc.objects.last().map(|o| &o.geometry),
                Some(Geometry::Point(_))
            ));
        }

        /// A sphere reaches 30 degrees at z = r sin 30 = 1.
        #[test]
        fn a_sphere_gives_the_latitude() {
            let mut a = with(2);
            typed(&mut a, "DraftAnglePoint\nAngle=30\n2,0.3,0.2\n");
            let p = added(&a);
            assert!((p[2] - 1.0).abs() < 1e-9, "{p:?}");
        }

        /// Acceptance: a surface that never reaches the angle near the pick is refused with
        /// a message, and nothing is added.
        #[test]
        fn an_angle_not_reached_is_refused() {
            let mut a = with(1);
            let before = undos(&a);
            // The cone's top cap is flat: its draft angle is 90 degrees everywhere.
            typed(&mut a, "DraftAnglePoint\n2.5,0,4\n");
            assert!(
                last(&a).contains("does not reach that draft angle near the pick"),
                "{}",
                last(&a)
            );
            assert_eq!(undos(&a), before);
        }
    }
}
