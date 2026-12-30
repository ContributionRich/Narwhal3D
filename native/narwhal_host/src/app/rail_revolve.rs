// SPDX-License-Identifier: GPL-3.0-or-later
//! RailRevolve (#1376): a profile revolved about an axis while its end follows a rail curve.
//! The geometry is `narwhal_pure_core::rail_revolve`; the prompts run with the curve tools
//! (`curves1`).
//!
//! MEASURED (help): Enter at the axis end uses the CPlane z-axis direction.
//! OURS: `ScaleHeight` starts at No, and the profile has to end on the rail.
use super::{App, Changed};
use crate::document::{Face, Geometry, NurbsSurface};
use crate::tess::P3;
use narwhal_host_document as hd;
use narwhal_pure_core::coords_message::py_format_g as shown;
use narwhal_pure_core::rail_revolve::{self, Refused};

const NAME: &str = "RailRevolve";

#[derive(Clone, Copy, Default)]
pub(super) struct Session {
    profile: Option<hd::Id>,
    rail: Option<hd::Id>,
    start: Option<P3>,
    scale_height: bool,
}

impl Session {
    pub(super) fn shown(&self) -> Vec<String> {
        let yes = if self.scale_height { "Yes" } else { "No" };
        vec![format!("ScaleHeight={yes}")]
    }

    /// Sets `ScaleHeight`; no value takes the other one.
    pub(super) fn set(&mut self, value: Option<&str>) -> Result<(), String> {
        let v = value.map(str::to_ascii_lowercase);
        let is = |name: &str, v: &str| !v.is_empty() && name.starts_with(v);
        self.scale_height = match v.as_deref() {
            None => !self.scale_height,
            Some(v) if is("yes", v) => true,
            Some(v) if is("no", v) => false,
            Some(_) => return Err("ScaleHeight must be Yes or No".into()),
        };
        Ok(())
    }

    pub(super) fn prompt(&self) -> &'static str {
        match self {
            Session { profile: None, .. } => "Select profile curve:",
            Session { rail: None, .. } => "Select rail curve:",
            Session { start: None, .. } => "Start of revolve axis:",
            _ => "End of revolve axis. Press Enter to use the CPlane Z axis direction:",
        }
    }

    /// The axis start, once picked (Enter then takes the CPlane Z direction from it).
    pub(super) fn axis_start(&self) -> Option<P3> {
        self.start
    }

    /// Both curves are chosen; the axis is next.
    pub(super) fn wants_points(&self) -> bool {
        self.rail.is_some()
    }
}

impl App {
    fn rail_revolve_curve(&self, id: hd::Id) -> Result<rail_revolve::Curve, String> {
        match self.geometry_of(id) {
            Some(Geometry::Curve(c)) => Ok(rail_revolve::Curve {
                order: c.order,
                knots: c.knots,
                cvs: c.cvs,
                rational: c.rational,
            }),
            _ => Err(format!("'{}' is not a curve", self.label_of(id))),
        }
    }

    /// The profile, the rail or both, in the order they were chosen. One that cannot be used is
    /// reported and left out.
    pub(super) fn rail_revolve_objects(&mut self, mut s: Session, ids: &[hd::Id]) -> Session {
        self.scene.selected.clear();
        for id in ids {
            let said = match self.rail_revolve_curve(*id) {
                Err(e) => e,
                Ok(_) if s.profile == Some(*id) => "the rail must be another curve".into(),
                Ok(_) => {
                    let place = if s.profile.is_none() {
                        &mut s.profile
                    } else {
                        &mut s.rail
                    };
                    *place = Some(*id);
                    continue;
                }
            };
            self.hud.cmd.message(format!("{NAME}: {said}"));
            break;
        }
        s
    }

    /// An axis point; the second one makes the surface. The session goes on when given back.
    pub(super) fn rail_revolve_point(&mut self, mut s: Session, q: P3) -> Result<Session, Changed> {
        let Some(start) = s.start else {
            s.start = Some(q);
            return Ok(s);
        };
        let made = self
            .rail_revolved(s, [start, q])
            .and_then(|g| self.rail_revolve_store(g));
        Err(match made {
            Ok(name) => self.curve_tool_end(format!("{NAME}: added {name}"), true),
            Err(e) => self.curve_tool_end(format!("{NAME}: {e}; nothing changed"), false),
        })
    }

    /// The new surface as ONE Undo record, on the current layer.
    fn rail_revolve_store(&mut self, g: Geometry) -> Result<String, String> {
        let label =
            (self.history.authority.as_ref()).map_or(String::new(), |a| a.edit_label.clone());
        self.history.set_label(NAME);
        let made = self.history.add(&mut self.scene.doc, g);
        self.history.set_label(&label);
        self.scene.rebuild();
        made
    }

    fn rail_revolved(&self, s: Session, axis: [P3; 2]) -> Result<Geometry, String> {
        let (Some(profile), Some(rail)) = (s.profile, s.rail) else {
            return Err("select a profile and a rail".into());
        };
        let (p, r) = (
            self.rail_revolve_curve(profile)?,
            self.rail_revolve_curve(rail)?,
        );
        let tolerance = self.model_tolerance();
        let s = rail_revolve::revolve(&p, &r, axis, s.scale_height, tolerance).map_err(
            |e| match e {
                Refused::Invalid => "a curve has invalid data".to_string(),
                Refused::NoAxis => "those points give no axis".into(),
                Refused::Apart(d) => format!(
                    "no end of the profile lies on the rail; the nearest is {} from it",
                    shown(d)
                ),
                Refused::EndOnAxis => "the profile meets the rail on the axis, so it has no \
                                       radius to scale"
                    .into(),
                Refused::RailOnAxis(_) => "the rail touches the axis".into(),
                Refused::NoHeight => "the profile meets the rail at the height of the axis \
                                      start, so its height cannot be scaled; use \
                                      ScaleHeight=No or another axis start"
                    .into(),
            },
        )?;
        let face = Face {
            surface: NurbsSurface {
                order: s.order,
                count: s.count,
                knots: s.knots,
                cvs: s.cvs,
                rational: s.rational,
            },
            planar: false,
            outer_loop: Vec::new(),
            inner_loops: Vec::new(),
            uv_loops: Vec::new(),
        };
        Ok(Geometry::Brep {
            faces: vec![face],
            edges: Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    fn steps(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    fn needs_opennurbs() {
        assert!(
            hd::opennurbs_available(),
            "this test needs the openNURBS document and must not skip"
        );
    }

    fn surface(a: &App) -> NurbsSurface {
        match &a.scene.doc.objects.last().unwrap().geometry {
            Geometry::Brep { faces, .. } => faces[0].surface.clone(),
            g => panic!("not a surface: {g:?}"),
        }
    }

    /// A slanted line from (1, 0, 0) to (2, 0, 3) and `rail`, and their names.
    fn curves(rail: &str) -> (App, [String; 2]) {
        let mut a = app();
        typed(&mut a, "Line\n1,0,0\n2,0,3\n");
        typed(&mut a, rail);
        a.scene.selected.clear();
        let ids = [0, 1].map(|k| a.scene.doc.objects[k].id_string());
        (a, ids)
    }

    const LINE: &str = "Line\n2,0,3\n2,4,6\n";

    /// Control points without their weights.
    fn points(s: &NurbsSurface) -> Vec<P3> {
        let point = |h: &[f64]| [h[0] / h[3], h[1] / h[3], h[2] / h[3]];
        s.cvs.chunks(4).map(point).collect()
    }

    /// By hand: at the rail's end (2, 4) the arms are turned and scaled from (2, 0), so the
    /// profile's start (1, 0) goes to (1, 2).
    #[test]
    fn rail_revolve_adds_one_surface_in_one_undo() {
        needs_opennurbs();
        for (option, z) in [("", 3.0), ("ScaleHeight=Yes\n", 0.0)] {
            let (mut a, [p, r]) = curves(LINE);
            let n = steps(&a);
            typed(&mut a, "RailRevolve\n");
            let prompt = |a: &App| a.curve_tool_prompt().unwrap();
            assert_eq!(prompt(&a), "Select profile curve ( ScaleHeight=No ):");
            typed(&mut a, &format!("{option}{p}\n"));
            assert!(prompt(&a).starts_with("Select rail curve"));
            typed(&mut a, &format!("{r}\n"));
            assert!(prompt(&a).starts_with("Start of revolve axis"));
            typed(&mut a, "0,0,0\n");
            assert!(prompt(&a).starts_with("End of revolve axis"));
            if option.is_empty() {
                // Enter: the axis runs along the CPlane Z (Top: world Z) from the start.
                typed(&mut a, "\n");
            } else {
                typed(&mut a, "0,0,9\n");
            }
            assert!(a.crv_tool.is_none());
            assert_eq!(a.scene.doc.objects.len(), 3, "{}", last(&a));
            assert_eq!(steps(&a), n + 1);
            assert!(last(&a).starts_with("RailRevolve: added "), "{}", last(&a));
            let s = surface(&a);
            assert_eq!((s.order, s.count), ([2, 2], [2, 2]));
            let want = [[1., 0., 0.], [1., 2., z], [2., 0., 3.], [2., 4., 6.]];
            assert_eq!(points(&s), want);
            a.refresh_display().unwrap();
            assert_eq!(surface(&a), s, "stored as drawn");
            typed(&mut a, "Undo\n");
            assert_eq!(a.scene.doc.objects.len(), 2);
            assert_eq!(steps(&a), n);
        }
    }

    /// Selected beforehand or clicked, the first curve is the profile and the second the rail.
    #[test]
    fn rail_revolve_takes_the_curves_in_the_order_they_are_chosen() {
        for clicked in [false, true] {
            let (mut a, _) = curves(LINE);
            if clicked {
                typed(&mut a, "RailRevolve\n");
                for at in [[1.25, 0., 0.75], [2., 2.5, 4.875]] {
                    let (x, y) = crate::snap::project(a.scene.camera(), at).unwrap();
                    a.click(x, y);
                }
            } else {
                a.scene.selected = vec![0, 1];
                typed(&mut a, "RailRevolve\n");
            }
            typed(&mut a, "0,0,0\n0,0,9\n");
            assert_eq!(a.scene.doc.objects.len(), 3, "{}", last(&a));
            assert_eq!(points(&surface(&a))[1], [1., 2., 3.]);
        }
    }

    /// A line down to the axis along a circle is a cone, whose point is one row of the grid.
    #[test]
    fn rail_revolve_draws_a_cone_to_its_point() {
        let mut a = app();
        typed(&mut a, "Line\n2,0,0\n0,0,3\nCircle\n0,0,0\n2\n");
        a.scene.selected = vec![0, 1];
        typed(&mut a, "RailRevolve\n0,0,0\n0,0,3\n");
        assert_eq!(a.scene.doc.objects.len(), 3, "{}", last(&a));
        let s = surface(&a);
        for (u, v) in [(0.0, 0.1), (0.3, 0.45), (0.8, 0.9)] {
            let at = |d: usize, t: f64| {
                let k = &s.knots[d];
                k[0] + t * (k[k.len() - 1] - k[0])
            };
            let [x, y, z] = crate::tess::surface_grid(&s, &[at(0, u)], &[at(1, v)]).unwrap()[0][0];
            assert!((x.hypot(y) - 2.0 * (1.0 - u)).abs() < 1e-12 && (z - 3.0 * u).abs() < 1e-12);
        }
    }

    #[test]
    fn rail_revolve_refuses_by_name_without_a_change() {
        for (rail, axis, message) in [
            (
                "Line\n2.5,0,3\n2.5,4,6\n",
                "0,0,0\n0,0,9\n",
                "the nearest is 0.5 from it",
            ),
            (LINE, "0,0,0\n0,0,0\n", "those points give no axis"),
            (LINE, "2,0,3\n2,0,9\n", "meets the rail on the axis"),
            (
                "Line\n2,0,3\n-2,0,6\n",
                "0,0,0\n0,0,9\n",
                "the rail touches the axis",
            ),
            (
                LINE,
                "ScaleHeight\n0,0,3\n0,0,9\n",
                "its height cannot be scaled",
            ),
        ] {
            let (mut a, [p, r]) = curves(rail);
            let n = steps(&a);
            typed(&mut a, &format!("RailRevolve\n{p} {r}\n{axis}"));
            assert!(last(&a).contains(message), "{message}: {}", last(&a));
            assert!(last(&a).ends_with("nothing changed"));
            assert_eq!((steps(&a), a.scene.doc.objects.len()), (n, 2));
            assert!(a.crv_tool.is_none());
        }
        // A wrong choice is told, and the same question is asked again.
        let (mut a, [p, r]) = curves(LINE);
        typed(&mut a, "Point\n9,9,9\n");
        a.scene.selected.clear();
        let point = a.scene.doc.objects[2].id_string();
        typed(&mut a, &format!("RailRevolve\n{point}\n"));
        assert!(last(&a).ends_with("is not a curve"), "{}", last(&a));
        typed(&mut a, &format!("{p}\n{p}\n"));
        assert!(last(&a).ends_with("the rail must be another curve"));
        assert!(a.curve_tool_prompt().unwrap().starts_with("Select rail"));
        typed(&mut a, "ScaleHeight=Maybe\n");
        assert_eq!(last(&a), "ScaleHeight must be Yes or No");
        typed(&mut a, &format!("{r}\n0,0,0\n0,0,9\n"));
        assert_eq!(a.scene.doc.objects.len(), 4, "{}", last(&a));
    }
}
