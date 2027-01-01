//! SPDX-License-Identifier: GPL-3.0-or-later
//! RemoveKnot on an untrimmed surface (#1208): the knot line nearest to the pick goes once
//! (`narwhal_pure_core::remove_knot::remove_line`) when the surface stays within the
//! document tolerance, each as ONE Undo record. The curve side is in `curves1`.
//!
//! OURS: the option, its default and the wording. As for InsertControlPoint, `Direction=U`
//! means the knot line that runs along U, so its knot is a V knot.
use super::*;
use crate::document::NurbsSurface;
use narwhal_pure_core::coords_message::py_format_g;
use narwhal_pure_core::insert_moved::Net;
use narwhal_pure_core::remove_knot::{interior_lines, remove_line};

const NAME: &str = "RemoveKnot";
const DIRECTIONS: [&str; 2] = ["U", "V"];

#[derive(Default)]
pub(super) struct Session {
    /// The picked object is a surface, so the direction counts.
    pub(super) surface: bool,
    /// The direction the knot line runs in: 0 U, 1 V, 2 Both (MEASURED
    /// insertcontrolpoint.htm#RemoveKnot "Specify the u, v, or both directions").
    along: usize,
    /// Knots removed in this run, each one Undo record (the `Undo` option takes the last
    /// one back).
    pub(super) removed: usize,
}

impl Session {
    pub(super) fn options(&self) -> Vec<String> {
        let mut o = Vec::new();
        if self.surface {
            // MEASURED: Direction (u, v or both) and Toggle, surfaces only.
            o.push(format!("Direction={}", ["U", "V", "Both"][self.along]));
            o.push("Toggle".into());
        }
        if self.removed > 0 {
            // MEASURED "Undo: Reverses the last action."
            o.push("Undo".into());
        }
        o
    }

    pub(super) fn set(&mut self, value: Option<&str>) -> Result<(), String> {
        let value = value.unwrap_or_default();
        self.along = ["U", "V", "Both"]
            .iter()
            .position(|d| d.eq_ignore_ascii_case(value) || d[..1].eq_ignore_ascii_case(value))
            .ok_or("Direction must be U, V or Both")?;
        Ok(())
    }

    /// Toggle: U and V swap; from Both it goes to U (DERIVED: "Toggles the direction
    /// between u and v").
    pub(super) fn toggle(&mut self) {
        self.along = usize::from(self.along == 0);
    }
}

/// The surface object `id` is, or why it is none that this command takes.
fn surface(doc: &hd::Document, id: hd::Id) -> Result<NurbsSurface, String> {
    use hd::display::DisplayGeometry as D;
    let mut faces = match doc
        .display(id)
        .map_err(|e| e.message().trim().to_string())?
    {
        D::Surface(s) => vec![s],
        D::Brep { faces, .. } => faces.into_iter().map(|f| f.surface).collect(),
        _ => return Err("is not a surface".into()),
    };
    if faces.len() != 1 {
        return Err("is a polysurface; removing its knot lines is not implemented yet".into());
    }
    doc.surface_snapshot(id)
        .map_err(|e| match e.message().trim() {
            "requires_single_untrimmed_surface" => {
                "is trimmed; removing its knot lines is not implemented yet"
            }
            "surface_display_transposed" => {
                "is held transposed from its surface; removing its knot lines is not \
                 implemented yet"
            }
            _ => "has no valid exact surface",
        })?;
    let s = faces.remove(0);
    Ok(NurbsSurface {
        order: s.order,
        count: s.count,
        knots: s.knots,
        cvs: s.cvs,
        rational: s.rational,
    })
}

impl App {
    /// Whether `id` is asked about as a surface.
    pub(super) fn removes_lines(&self, id: hd::Id) -> bool {
        use hd::display::DisplayGeometry as D;
        let shown = self.history.authority.as_ref().map(|a| a.doc.display(id));
        matches!(shown, Some(Ok(D::Surface(_) | D::Brep { .. })))
    }

    /// `id` with the surface `new`, as ONE Undo record.
    fn replace_surface(
        &mut self,
        id: hd::Id,
        new: &hd::display::NurbsSurface,
    ) -> Result<(), String> {
        let a = self.history.authority.as_mut().ok_or("no document")?;
        let object = a.doc.object_with_changed_surface(id, new);
        let object = object.map_err(|e| e.message().trim().to_string())?;
        a.step(NAME, |t| t.replace_object(object))?;
        self.history.refresh_all(&mut self.scene.doc)
    }

    /// The knot line of the surface `id` in the chosen direction that is the nearest by
    /// `away` loses one of its occurrences; the loop then asks for the next point.
    pub(super) fn remove_line_near(
        &mut self,
        id: hd::Id,
        away: impl Fn(&NurbsCurve) -> f64,
    ) -> Changed {
        let name = self.label_of(id);
        let Some(a) = self.history.authority.as_ref() else {
            return self.curve_tool_end(format!("{NAME}: no document"), false);
        };
        let s = match surface(&a.doc, id) {
            Ok(s) => s,
            Err(e) => {
                return self.curve_tool_end(format!("{NAME}: '{name}' {e}; nothing changed"), false)
            }
        };
        let chosen = self.crv_tool.as_ref().expect("running").remove_line.along;
        let net = Net {
            order: s.order,
            count: s.count,
            knots: s.knots.clone(),
            cvs: s.cvs.clone(),
            rational: s.rational,
        };
        let [Some(u_lines), Some(v_lines)] = [1, 0].map(|d| interior_lines(&net, d)) else {
            return self.curve_tool_end(
                format!("{NAME}: '{name}' has invalid surface data; nothing changed"),
                false,
            );
        };
        // Lines along U have V knots, and the other way round.
        let lines_along = |along: usize| if along == 0 { &u_lines } else { &v_lines };
        // The knot line itself, exactly.
        let line = |along: usize, t: f64| {
            super::super::dir::iso(&s, along, t).map(|cvs| NurbsCurve {
                order: s.order[along],
                knots: s.knots[along].clone(),
                cvs,
                rational: s.rational,
            })
        };
        let dirs: &[usize] = if chosen == 2 {
            &[0, 1]
        } else {
            std::slice::from_ref(&chosen)
        };
        let nearest = dirs
            .iter()
            .flat_map(|&along| lines_along(along).iter().map(move |&t| (along, t)))
            .map(|(along, t)| (along, t, line(along, t).map_or(f64::INFINITY, |c| away(&c))))
            .min_by(|a, b| a.2.total_cmp(&b.2));
        let Some((along, t, _)) = nearest else {
            let none = format!("{NAME}: '{name}' has no knot line between its edges");
            if chosen == 2 || lines_along(1 - chosen).is_empty() {
                return self.curve_tool_end(format!("{none}; nothing changed"), false);
            }
            let (d, o) = (DIRECTIONS[chosen], DIRECTIONS[1 - chosen]);
            return self.curve_tool_say(
                format!("{none} along {d}, only along {o}; nothing changed"),
                false,
            );
        };
        let across = 1 - along;
        let place = format!("{} = {}", DIRECTIONS[across], py_format_g(t));
        let tolerance = self.model_tolerance();
        let removed = match remove_line(&net, across, t) {
            Some(r) if r.deviation <= tolerance => r.net,
            Some(r) => {
                return self.curve_tool_say(
                    format!(
                        "{NAME}: without the knot line at {place} '{name}' could move by {}, \
                         more than the tolerance {}; nothing changed",
                        py_format_g(r.deviation),
                        py_format_g(tolerance)
                    ),
                    false,
                )
            }
            None => {
                return self.curve_tool_say(
                    format!(
                        "{NAME}: the knot line at {place} of '{name}' cannot be removed; \
                         nothing changed"
                    ),
                    false,
                )
            }
        };
        let [nu, nv] = removed.count;
        let new = hd::display::NurbsSurface {
            order: removed.order,
            count: removed.count,
            knots: removed.knots,
            cvs: removed.cvs,
            rational: removed.rational,
        };
        let done = self.replace_surface(id, &new);
        self.scene.rebuild();
        match done {
            Ok(_) => {
                self.crv_tool.as_mut().expect("running").remove_line.removed += 1;
                self.curve_tool_say(
                    format!("{name}: knot line removed at {place}; {nu} by {nv} control points"),
                    true,
                )
            }
            Err(e) => self.curve_tool_end(format!("{NAME}: {e}"), false),
        }
    }
}

impl App {
    /// RemoveKnot's `Undo` (MEASURED "Reverses the last action"): the last knot this run
    /// removed comes back (its Undo record is undone); the command goes on.
    pub(super) fn remove_knot_undo(&mut self) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        if r.remove_line.removed == 0 {
            return self.curve_tool_say(format!("{NAME}: nothing to undo"), false);
        }
        r.remove_line.removed -= 1;
        let undone = self.history.undo(&mut self.scene.doc);
        self.scene.rebuild();
        let msg = if undone {
            format!("{NAME}: the last knot removed is back")
        } else {
            format!("{NAME}: nothing to undo")
        };
        self.curve_tool_say(msg, undone)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};
    use crate::document::Face;

    fn said(a: &App) -> String {
        a.hud.cmd.transcript().join("\n")
    }

    fn undos(a: &App) -> usize {
        let h = a.history.authority.as_ref();
        h.map_or(0, |h| h.doc.undo_count())
    }

    fn sheet(order: [usize; 2], knots: [&[f64]; 2], points: &[P3]) -> Geometry {
        let count = [0, 1].map(|d| knots[d].len() + 2 - order[d]);
        assert_eq!(count[0] * count[1], points.len());
        Geometry::Brep {
            faces: vec![Face {
                surface: NurbsSurface {
                    order,
                    count,
                    knots: knots.map(<[f64]>::to_vec),
                    cvs: points.iter().flat_map(|p| [p[0], p[1], p[2], 1.]).collect(),
                    rational: false,
                },
                planar: false,
                outer_loop: Vec::new(),
                inner_loops: Vec::new(),
                uv_loops: Vec::new(),
            }],
            edges: Vec::new(),
        }
    }

    fn put(a: &mut App, g: Geometry) -> hd::Id {
        a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
        hd::Id(a.scene.doc.objects.last().unwrap().id)
    }

    fn surface(a: &App, id: hd::Id) -> NurbsSurface {
        match a.geometry_of(id) {
            Some(Geometry::Brep { faces, .. }) => faces[0].surface.clone(),
            g => panic!("{g:?}"),
        }
    }

    /// By hand: the arch (0,0,0) (4,0,8) (8,0,0), swept 4 along Y, with the knot 0.5 put into
    /// U and 0.25 into V.
    fn arch() -> Geometry {
        let across = [[0., 0.], [2., 4.], [6., 4.], [8., 0.]];
        let points: Vec<P3> = across
            .iter()
            .flat_map(|p| [0., 1., 4.].map(|y| [p[0], y, p[1]]))
            .collect();
        sheet([3, 2], [&[0., 0., 0.5, 1., 1.], &[0., 0.25, 1.]], &points)
    }

    /// Acceptance 1, 3 and 4: each knot line goes once, in the direction asked for, and
    /// leaves the control points there were before it was put in; one Undo step each, and
    /// the file holds the result.
    #[test]
    fn remove_line_gives_the_surface_before_the_knots_back() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let id = put(&mut a, arch());
        let (first, n) = (surface(&a, id), undos(&a));
        typed(&mut a, "RemoveKnot\n");
        assert_eq!(a.prompt(), "Select curve or surface for knot removal:");
        typed(&mut a, &format!("{}\n", id.to_uuid_string()));
        assert_eq!(
            a.prompt(),
            "Point on surface near the knot line to remove. Press Enter when done \
             ( Direction=U  Toggle ):"
        );
        typed(&mut a, "4,1,4\n");
        let one = surface(&a, id);
        assert_eq!((one.order, one.count), ([3, 2], [4, 2]), "{}", said(&a));
        assert_eq!(one.knots, [vec![0., 0., 0.5, 1., 1.], vec![0., 1.]]);
        assert!(said(&a).contains("knot line removed at V = 0.25; 4 by 2 control points"));
        typed(&mut a, "Direction=V\n4,1,4\n");
        let two = surface(&a, id);
        assert_eq!((two.order, two.count), ([3, 2], [3, 2]), "{}", said(&a));
        assert_eq!(two.knots, [vec![0., 0., 1., 1.], vec![0., 1.]]);
        assert!(said(&a).contains("knot line removed at U = 0.5; 3 by 2 control points"));
        let by_hand = [
            [0., 0., 0.],
            [0., 4., 0.],
            [4., 0., 8.],
            [4., 4., 8.],
            [8., 0., 0.],
            [8., 4., 0.],
        ];
        for (h, p) in two.cvs.chunks_exact(4).zip(by_hand) {
            assert!(dist([h[0], h[1], h[2]], p) < 1e-9 && h[3] == 1.0, "{h:?}");
        }
        assert_eq!(undos(&a), n + 2);
        // Nothing is left in either direction, which ends the command.
        typed(&mut a, "4,1,4\n");
        assert!(said(&a).ends_with("has no knot line between its edges; nothing changed"));
        assert!(a.crv_tool.is_none());
        let doc = &mut a.history.authority.as_mut().unwrap().doc;
        let file = std::env::temp_dir().join(format!("remove-line-{}.3dm", std::process::id()));
        doc.save_3dm_copy(&file).unwrap();
        let read = hd::Document::open_3dm(&file).unwrap();
        std::fs::remove_file(&file).unwrap();
        let hd::display::DisplayGeometry::Surface(s) = read.display(id).unwrap() else {
            panic!("not a surface")
        };
        assert_eq!(
            (s.count, &s.knots, &s.cvs),
            (two.count, &two.knots, &two.cvs)
        );
        typed(&mut a, "Undo\n");
        assert_eq!(surface(&a, id), one);
        typed(&mut a, "Undo\n");
        assert_eq!(surface(&a, id), first);
        typed(&mut a, "Redo\nRedo\n");
        assert_eq!(surface(&a, id), two);
    }

    /// B38.6 (MEASURED insertcontrolpoint.htm#RemoveKnot): Direction=Both takes the knot
    /// line nearest the pick in either direction, Toggle swaps U and V, and Undo takes the
    /// last removal back within the command.
    #[test]
    fn remove_knot_both_toggle_and_undo() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let id = put(&mut a, arch());
        let (first, n) = (surface(&a, id), undos(&a));
        typed(&mut a, &format!("RemoveKnot\n{}\n", id.to_uuid_string()));
        typed(&mut a, "Toggle\n");
        assert!(a.prompt().contains("Direction=V  Toggle"), "{}", a.prompt());
        typed(&mut a, "Toggle\nDirection=Both\n");
        assert!(a.prompt().contains("Direction=Both"), "{}", a.prompt());
        // Near the U = 0.5 line (x = 4) far from the V = 0.25 line (y = 1): U goes.
        typed(&mut a, "4,3.8,8\n");
        let one = surface(&a, id);
        assert_eq!(one.knots[0], vec![0., 0., 1., 1.], "{}", said(&a));
        assert_eq!(one.knots[1], first.knots[1]);
        assert!(a.prompt().contains("Undo"), "{}", a.prompt());
        typed(&mut a, "Undo\n");
        assert_eq!(surface(&a, id), first, "{}", said(&a));
        assert_eq!(undos(&a), n);
        assert!(!a.prompt().contains("Undo"), "{}", a.prompt());
        assert!(a.crv_tool.is_some(), "the command goes on");
        // Near the V = 0.25 line (y = 1) under Both: V goes.
        let p = surface(&a, id);
        let x0 = p.cvs[0];
        typed(&mut a, &format!("{},1,{}\n", x0 + 0.5, p.cvs[2] + 0.5));
        let two = surface(&a, id);
        assert_eq!(two.knots[1], vec![0., 1.], "{}", said(&a));
        assert_eq!(two.knots[0], first.knots[0]);
    }

    /// Acceptance 2: a fold needs its knot line. It stays, the reason names the distance, and the command goes on to a line that can go.
    #[test]
    fn remove_line_refuses_a_line_the_surface_needs() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        // Along X: flat, a ridge at 6, down to 0 again. The knot at 1 is not needed.
        let points: Vec<P3> = [[0., 0.], [3., 1.5], [6., 3.], [12., 0.]]
            .iter()
            .flat_map(|p| [0., 5.].map(|y| [p[0], y, p[1]]))
            .collect();
        let id = put(
            &mut a,
            sheet([2, 2], [&[0., 1., 2., 4.], &[0., 1.]], &points),
        );
        let (first, n) = (surface(&a, id), undos(&a));
        a.scene.selected = vec![0];
        typed(&mut a, "RemoveKnot\nDirection=V\n");
        typed(&mut a, "5.5,9,3\n");
        let t = said(&a);
        assert!(t.contains("without the knot line at U = 2 '"), "{t}");
        assert!(t.contains("more than the tolerance 0.01; nothing changed"));
        let by = t.split("could move by ").nth(1).unwrap();
        let by: f64 = by.split(',').next().unwrap().parse().unwrap();
        // From (6, 3) to the point (6, 1) of the chord from (3, 1.5) to (12, 0) at that knot.
        assert!((by - 2.0).abs() < 1e-9, "{by}");
        assert_eq!((surface(&a, id), undos(&a)), (first, n));
        assert!(a.crv_tool.is_some(), "the command goes on");
        typed(&mut a, "2,-4,1\n");
        let after = surface(&a, id);
        assert_eq!((after.count, undos(&a)), ([3, 2], n + 1), "{}", said(&a));
        assert_eq!(after.knots[0], [0., 2., 4.]);
        assert_eq!(after.cvs[8..11], [6., 0., 3.]);
    }

    /// A click takes the knot line drawn nearest to it, also for a surface above the
    /// construction plane and away from its control points.
    #[test]
    fn remove_line_click_takes_the_nearest_line_on_screen() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let points: Vec<P3> = (0..5)
            .flat_map(|i| [0., 8.].map(|y| [2.0 * f64::from(i), y, 9.]))
            .collect();
        let id = put(
            &mut a,
            sheet([2, 2], [&[0., 1., 2., 3., 4.], &[0., 1.]], &points),
        );
        a.scene.selected = vec![0];
        typed(&mut a, "RemoveKnot\nDirection=V\n");
        let (x, y) = crate::snap::project(a.scene.camera(), [6.3, 4.0, 9.0]).unwrap();
        a.click(x, y);
        let after = surface(&a, id);
        assert_eq!(after.knots[0], [0., 1., 2., 4.], "{}", said(&a));
    }

    /// A surface held as a one-face polysurface that is turned over, as the exact commands
    /// make them, closed around: it stays one, on the same side and closed, with its notes
    /// but without the recipe of the old surface.
    #[test]
    fn remove_line_keeps_a_polysurface_of_one_face() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let square = [[0., 0.], [2., 0.], [4., 0.], [4., 4.], [0., 4.], [0., 0.]];
        let cv: Vec<f64> = square
            .iter()
            .flat_map(|p| [0., 5.].map(|z| [p[0], p[1], z]).concat())
            .collect();
        let knots = [0., 1., 2., 3., 4., 5.];
        let bytes =
            hd::build::nurbs_surface(false, [2, 2], [6, 2], &cv, &knots, &[0., 1.]).unwrap();
        let bytes = hd::build::brep_from_surface(&bytes).unwrap();
        let mut other = hd::Document::new().unwrap();
        let object = other.new_object(bytes, other.current_layer()).unwrap();
        let id = object.id;
        let mut t = other.begin("tube");
        t.add_object(object).unwrap();
        assert!(t.commit());
        let bytes = other.flipped_brep_archive(id).unwrap();
        let bytes = hd::build::with_user_string(&bytes, "note", Some("kept")).unwrap();
        let bytes = hd::build::with_user_string(&bytes, hd::RECIPE_KEY, Some("{}")).unwrap();
        a.ensure_authority().unwrap();
        let h = a.history.authority.as_mut().unwrap();
        let object = h.doc.new_object(bytes, h.doc.current_layer()).unwrap();
        let id = object.id;
        h.step("tube", |t| t.add_object(object)).unwrap();
        a.history.refresh_all(&mut a.scene.doc).unwrap();
        a.scene.rebuild();
        let face = |a: &App| {
            let doc = &a.history.authority.as_ref().unwrap().doc;
            let object = doc.object(id).unwrap();
            assert_eq!(object.geometry.class, "ON_Brep");
            assert_eq!(object.geometry.user_string("note"), Some("kept"));
            let recipe = object.geometry.user_string(hd::RECIPE_KEY).is_some();
            let facts = doc.what(id).unwrap().facts;
            match doc.display(id).unwrap() {
                hd::display::DisplayGeometry::Brep { faces, .. } if faces.len() == 1 => {
                    (faces[0].clone(), facts.vertices, recipe)
                }
                g => panic!("{g:?}"),
            }
        };
        let (before, vertices, recipe) = face(&a);
        assert!(before.reversed && recipe);
        a.scene.selected = vec![0];
        typed(&mut a, "RemoveKnot\nDirection=V\n");
        // The corner at (4, 0) stays, the knot in the flat side at (2, 0) goes.
        typed(&mut a, "4,-1,2\n");
        assert!(said(&a).ends_with("; nothing changed"), "{}", said(&a));
        assert_eq!(face(&a), (before, vertices, true));
        typed(&mut a, "2,-1,2\n");
        let (after, now, recipe) = face(&a);
        assert_eq!(after.surface.count, [5, 2], "{}", said(&a));
        assert_eq!(after.surface.knots[0], [0., 2., 3., 4., 5.]);
        assert!(after.reversed && !recipe);
        // Closed around: one vertex at each end, where an open sheet has two.
        assert_eq!((now, vertices), (2, 2));
        typed(&mut a, "\nUndo\n");
        assert_eq!(face(&a).0.surface.count, [6, 2]);
    }

    /// The exact kernel's own open extrusion of a curve with a knot that is not needed.
    #[cfg(feature = "exact")]
    #[test]
    fn remove_line_takes_an_exact_extrusion() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        typed(&mut a, "Curve\n0,0,0\n0,6,0\n6,6,0\n6,0,0\n\n");
        let curve = hd::Id(a.scene.doc.objects[0].id).to_uuid_string();
        typed(&mut a, &format!("InsertKnot\n{curve}\n3,4.5,0\n\n"));
        a.scene.selected = vec![0];
        typed(&mut a, "ExtrudeCrv\nSolid=No\n4\n");
        let id = hd::Id(a.scene.doc.objects.last().unwrap().id);
        let master = |a: &App| {
            let doc = &a.history.authority.as_ref().unwrap().doc;
            let master = doc.object(id).unwrap().master.as_ref().expect("a master");
            let bounds = master.summary["bounds"].as_array().unwrap();
            let bounds: Vec<f64> = bounds.iter().map(|v| v.as_f64().unwrap()).collect();
            (master.summary["face_types"].clone(), bounds)
        };
        let (n, before) = (undos(&a), master(&a));
        typed(&mut a, &format!("RemoveKnot\n{}\n", id.to_uuid_string()));
        typed(&mut a, "3,4.5,2\nDirection=V\n3,4.5,2\n");
        assert!(said(&a).contains("knot line removed at "), "{}", said(&a));
        assert_eq!(undos(&a), n + 1);
        let after = master(&a);
        // An extrusion before; now the NURBS surface itself.
        assert_eq!(after.0, serde_json::json!({"BSPLINE": 1}));
        let same = |(a, b): (&f64, &f64)| (a - b).abs() < 1e-6;
        assert!(
            after.1.iter().zip(&before.1).all(same),
            "{after:?} {before:?}"
        );
        typed(&mut a, "3,4.5,2\n");
        assert!(said(&a).ends_with("has no knot line between its edges; nothing changed"));
        typed(&mut a, "Undo\n");
        assert_eq!(master(&a), before);
    }

    /// Refused by name with nothing changed. A direction without knot lines is not the end
    /// when the other has some.
    #[test]
    fn remove_line_refuses_by_name() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let points = [0., 4., 8.].map(|x| [[x, 0., 0.], [x, 5., 0.]]).concat();
        let id = put(&mut a, sheet([2, 2], [&[0., 1., 2.], &[0., 1.]], &points));
        typed(&mut a, "Box\n20,0,0\n24,4,0\n3\n");
        let solid = hd::Id(a.scene.doc.objects.last().unwrap().id);
        let (first, n) = (surface(&a, id), undos(&a));
        typed(&mut a, &format!("RemoveKnot\n{}\n", id.to_uuid_string()));
        for (input, why) in [
            (
                "4,1,0",
                "between its edges along U, only along V; nothing changed",
            ),
            ("Direction=W", "Direction must be U, V or Both"),
        ] {
            typed(&mut a, &format!("{input}\n"));
            assert!(said(&a).contains(why), "{why}: {}", said(&a));
            assert!(a.crv_tool.is_some());
        }
        typed(&mut a, "\n");
        assert!(a.crv_tool.is_none());
        typed(&mut a, &format!("RemoveKnot\n{}\n", solid.to_uuid_string()));
        typed(&mut a, "20,1,0\n");
        let t = said(&a);
        assert!(
            t.ends_with("removing its knot lines is not implemented yet; nothing changed"),
            "{t}"
        );
        assert!(a.crv_tool.is_none());
        assert_eq!((surface(&a, id), undos(&a)), (first, n));
    }
}
