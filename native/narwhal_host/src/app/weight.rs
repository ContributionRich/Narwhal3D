//! SPDX-License-Identifier: GPL-3.0-or-later
//! Weight (#1441): a typed weight for the control points that are selected, on curves and
//! single surfaces, as ONE Undo step (`narwhal_pure_core::cv_weights`). The control points
//! stay where they are.
//!
//! OURS: the value is typed; there is no slider.
use super::*;
use narwhal_pure_core::coords_message::py_format_g;
use narwhal_pure_core::cv_weights::{with_weight, Net, LEAST, MOST};

pub(super) fn points(n: usize) -> String {
    format!("{n} control point{}", if n == 1 { "" } else { "s" })
}

/// The homogeneous control points of a curve or a surface object, and their net.
pub(super) fn net(g: &Geometry) -> Option<(Net<'_>, &[f64])> {
    match g {
        Geometry::Curve(c) => Some((
            Net {
                order: [c.order, 1],
                count: [c.cvs.len() / 4, 1],
                knots: [&c.knots, &[]],
            },
            &c.cvs,
        )),
        Geometry::Brep { faces, edges } if crate::authority::surface_object(faces, edges) => {
            let s = &faces[0].surface;
            Some((
                Net {
                    order: s.order,
                    count: s.count,
                    knots: [&s.knots[0], &s.knots[1]],
                },
                &s.cvs,
            ))
        }
        _ => None,
    }
}

impl App {
    /// The step for the selected control points, or why there is none.
    pub(super) fn weight_begin(&mut self, r: Running) -> Changed {
        let say = |a: &mut App, e: String| a.curve_tool_end(format!("Weight: {e}"), false);
        if self.sel_points.is_empty() {
            return say(
                self,
                "no control points are selected; turn them on (PointsOn) and select them first"
                    .into(),
            );
        }
        if let Some(e) = self.edit_point_picked() {
            return say(self, e);
        }
        for (id, _) in self.sel_points.clone() {
            let name = self.label_of(hd::Id(id));
            let g = self.geometry_of(hd::Id(id));
            if self.trimmed_surface(&id).is_some() || g.as_ref().and_then(net).is_none() {
                return say(
                    self,
                    format!(
                        "'{name}' is not a curve or an untrimmed surface; weights of its \
                         control points are not implemented yet"
                    ),
                );
            }
            if self.cage_binding_of(id).is_some() {
                return say(
                    self,
                    format!("'{name}' is a cage, whose points need the weight 1"),
                );
            }
        }
        self.crv_tool = Some(r);
        self.ask_curve_tool();
        quiet()
    }

    /// The weight all selected control points have; `None` when they differ.
    fn weight_now(&self) -> Option<f64> {
        let mut all = self.sel_points.iter().map(|(id, k)| {
            let g = self.geometry_of(hd::Id(*id))?;
            net(&g)?.1.get(4 * k + 3).copied()
        });
        let first = all.next()??;
        all.all(|w| w == Some(first)).then_some(first)
    }

    pub(super) fn weight_prompt(&self) -> String {
        let now = self.weight_now().map_or("varies".into(), py_format_g);
        format!(
            "Weight of {}, from {LEAST} to {MOST} <{now}>:",
            points(self.sel_points.len())
        )
    }

    /// The typed weight. Enter alone keeps the weights.
    pub(super) fn weight_input(&mut self, text: &str) -> Changed {
        if text.is_empty() {
            return self.curve_tool_end("Weight: nothing changed".into(), false);
        }
        let w = match text.parse::<f64>() {
            Ok(w) if (LEAST..=MOST).contains(&w) => w,
            _ => {
                return self.curve_tool_say(
                    format!("Weight: type a number from {LEAST} to {MOST}, not \"{text}\""),
                    false,
                )
            }
        };
        let picked = self.sel_points.clone();
        let mut new: Vec<([u8; 16], Vec<f64>)> = Vec::new();
        for (id, _) in &picked {
            if new.iter().any(|(k, _)| k == id) {
                continue;
            }
            let g = self.geometry_of(hd::Id(*id));
            let on: Vec<usize> = picked.iter().filter(|p| p.0 == *id).map(|p| p.1).collect();
            let made = g
                .as_ref()
                .and_then(net)
                .and_then(|(n, cvs)| Some((with_weight(&n, cvs, &on, w)?, cvs)));
            match made {
                Some((made, cvs)) if made != cvs => new.push((*id, made)),
                Some(_) => {}
                None => {
                    let name = self.label_of(hd::Id(*id));
                    return self.curve_tool_end(
                        format!("Weight: '{name}' has invalid data; nothing changed"),
                        false,
                    );
                }
            }
        }
        let (count, shown) = (points(picked.len()), py_format_g(w));
        if new.is_empty() {
            return self.curve_tool_end(
                format!("Weight: {count} already of weight {shown}; nothing changed"),
                false,
            );
        }
        let names: Vec<String> = new
            .iter()
            .filter_map(|(id, _)| self.display_name(hd::Id(*id)))
            .collect();
        let r = self
            .history
            .modify_each(&mut self.scene.doc, &names, |id, g| {
                let (cvs, rational) = match g {
                    Geometry::Curve(c) => (&mut c.cvs, &mut c.rational),
                    Geometry::Brep { faces, .. } => {
                        let s = &mut faces[0].surface;
                        (&mut s.cvs, &mut s.rational)
                    }
                    _ => return Err("no control points".into()),
                };
                if let Some((_, made)) = new.iter().find(|(k, _)| k == id) {
                    cvs.clone_from(made);
                    *rational = true;
                }
                Ok(())
            });
        if let Err(e) = r {
            return self.curve_tool_end(format!("Weight: {e}"), false);
        }
        // The caller rebuilds the scene for a changed document, which clears the selection.
        self.scene.keep_after_rebuild = self.scene.selected_ids();
        self.curve_tool_end(format!("Weight: {count} now of weight {shown}"), true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};

    fn said(a: &App) -> String {
        a.hud.cmd.transcript().join("\n")
    }

    fn curve(a: &App, id: [u8; 16]) -> NurbsCurve {
        match a.geometry_of(hd::Id(id)) {
            Some(Geometry::Curve(c)) => c,
            g => panic!("not a curve: {g:?}"),
        }
    }

    fn undo_count(a: &App) -> usize {
        let h = a.history.authority.as_ref();
        h.map_or(0, |h| h.doc.undo_count())
    }

    fn put(a: &mut App, g: Geometry) -> [u8; 16] {
        a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
        a.scene.doc.objects.last().unwrap().id
    }

    fn corner(a: &mut App) -> [u8; 16] {
        put(
            a,
            Geometry::Curve(NurbsCurve {
                order: 3,
                knots: vec![0., 0., 1., 1.],
                cvs: vec![5., 0., 0., 1., 5., 5., 0., 1., 0., 5., 0., 1.],
                rational: false,
            }),
        )
    }

    /// Acceptance: a square corner with the weight sqrt(2)/2 is a quarter circle. One Undo
    /// step, and the points and the selection stay.
    #[test]
    fn weight_makes_a_quarter_circle_of_a_corner_in_one_undo() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let id = corner(&mut a);
        let before = curve(&a, id);
        a.scene.selected = vec![0];
        a.points_on = vec![id];
        a.sel_points = vec![(id, 1)];
        typed(&mut a, "Weight\n");
        assert_eq!(a.prompt(), "Weight of 1 control point, from 0.1 to 10 <1>:");
        typed(&mut a, "0.7071067811865476\n");
        assert!(a.crv_tool.is_none());
        let after = curve(&a, id);
        assert!(after.rational, "{}", said(&a));
        let n = nurbs(&after).unwrap();
        for i in 0..=100 {
            let r = dist(n.point(f64::from(i) / 100.0), [0.; 3]);
            assert!((r - 5.0).abs() < 1e-12, "{i}: {r}");
        }
        assert!(dist(a.control_points(&id)[1], [5., 5., 0.]) < 1e-12);
        assert_eq!((a.scene.selected.len(), a.sel_points.len()), (1, 1));
        assert!(said(&a).contains("Weight: 1 control point now of weight 0.707107"));
        typed(&mut a, "Undo\n");
        assert_eq!(curve(&a, id), before);
    }

    /// Acceptance: the weight 1 on points of weight 1 changes nothing, 11 is refused, and
    /// the step goes on. Enter and Esc leave everything.
    #[test]
    fn weight_refuses_what_is_out_of_range_and_keeps_an_equal_weight() {
        let mut a = app();
        let id = corner(&mut a);
        let before = curve(&a, id);
        a.points_on = vec![id];
        a.sel_points = vec![(id, 0), (id, 1)];
        let undo = undo_count(&a);
        typed(&mut a, "Weight\n1\n");
        assert!(said(&a).contains("2 control points already of weight 1; nothing changed"));
        assert!(a.crv_tool.is_none());
        typed(&mut a, "Weight\n");
        for bad in ["11", "0.05", "-1", "nan", "heavy"] {
            typed(&mut a, &format!("{bad}\n"));
            assert!(said(&a).ends_with(&format!("from 0.1 to 10, not \"{bad}\"")));
            assert!(a.crv_tool.is_some(), "{bad}");
        }
        typed(&mut a, "\n");
        assert!(a.crv_tool.is_none());
        typed(&mut a, "Weight\n");
        a.key(crate::app::Key::Esc, 0, "");
        assert!(a.crv_tool.is_none());
        assert_eq!(curve(&a, id), before);
        assert_eq!(undo_count(&a), undo, "no Undo step");
    }

    /// A curve and a surface at once; the prompt says when the weights differ.
    #[test]
    fn weight_takes_points_of_curves_and_surfaces_together() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let c = corner(&mut a);
        let at = |k: usize| [(k / 3) as f64 * 2.0, (k % 3) as f64 * 2.0, 3.0, 1.0];
        let face = crate::document::Face {
            surface: crate::document::NurbsSurface {
                order: [3, 3],
                count: [3, 3],
                knots: [vec![0., 0., 1., 1.], vec![0., 0., 1., 1.]],
                cvs: (0..9).flat_map(at).collect(),
                rational: false,
            },
            planar: true,
            outer_loop: Vec::new(),
            inner_loops: Vec::new(),
            uv_loops: Vec::new(),
        };
        let s = put(
            &mut a,
            Geometry::Brep {
                faces: vec![face],
                edges: Vec::new(),
            },
        );
        let weights = |a: &App, id: [u8; 16]| -> Vec<f64> {
            let g = a.geometry_of(hd::Id(id)).unwrap();
            let (_, cvs) = net(&g).expect("a net");
            cvs.chunks(4).map(|h| h[3]).collect()
        };
        a.points_on = vec![c, s];
        a.sel_points = vec![(c, 1), (s, 2), (s, 3)];
        typed(&mut a, "Weight\n4\n");
        assert_eq!(weights(&a, c), [1., 4., 1.], "{}", said(&a));
        assert_eq!(weights(&a, s), [1., 1., 4., 4., 1., 1., 1., 1., 1.]);
        a.sel_points = vec![(s, 0), (s, 3)];
        typed(&mut a, "Weight\n");
        assert_eq!(
            a.prompt(),
            "Weight of 2 control points, from 0.1 to 10 <varies>:"
        );
        // A click on an object between the steps changes nothing.
        a.scene.selected.clear();
        let cam = *a.scene.camera();
        let (x, y) = crate::snap::project(&cam, [2.0, 2.0, 3.0]).unwrap();
        assert!(a.pick_object(x, y).is_some(), "the click must hit");
        a.click(x, y);
        assert!(a.scene.selected.is_empty());
        assert_eq!(a.sel_points.len(), 2);
        typed(&mut a, "\n");
        typed(&mut a, "Undo\n");
        assert_eq!(weights(&a, c), [1.; 3], "one Undo step for both");
        assert_eq!(weights(&a, s), [1.; 9]);
    }

    #[test]
    fn weight_needs_selected_points_of_its_kinds() {
        let mut a = app();
        let id = corner(&mut a);
        a.scene.selected = vec![0];
        typed(&mut a, "Weight\n");
        assert!(said(&a).contains("Weight: no control points are selected"));
        assert!(a.crv_tool.is_none());
        typed(&mut a, "Point\n1,2,0\n");
        let p = a.scene.doc.objects.last().unwrap().id;
        a.points_on = vec![id, p];
        a.sel_points = vec![(id, 1), (p, 0)];
        typed(&mut a, "Weight\n");
        assert!(said(&a).contains("is not a curve or an untrimmed surface"));
        assert!(a.crv_tool.is_none());
        // A cage: its map is made from plain points.
        a.scene.selected.clear();
        let line = a.scene.doc.objects[0].id_string();
        typed(&mut a, &format!("CageEdit\n{line}\n\nBoundingBox\n\n\n\n"));
        let cage = a.scene.doc.objects.last().unwrap().id;
        assert!(a.cage_binding_of(cage).is_some(), "{}", said(&a));
        a.points_on = vec![cage];
        a.sel_points = vec![(cage, 0)];
        typed(&mut a, "Weight\n");
        assert!(said(&a).ends_with("is a cage, whose points need the weight 1"));
        assert!(a.crv_tool.is_none());
    }
}
