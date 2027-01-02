//! SPDX-License-Identifier: GPL-3.0-or-later
//! SetPt (#1431): the chosen X, Y and Z coordinates of whole objects, or of the control
//! points selected when the command starts, set to those of a picked location
//! (`narwhal_pure_core::set_coordinates`), in World or in the CPlane, as ONE Undo step.
//!
//! Curves and untrimmed surfaces get new control points and stay exact NURBS, points move,
//! and a block instance moves as a whole by its insertion point. Anything else is refused
//! by name, and so is a curve that would shrink to a point or a surface to a line.
//!
//! OURS: command-line options in place of a dialog, their defaults, and the wording.
use super::*;
use narwhal_pure_core::set_coordinates::{spread, Place};

/// The options, remembered for the session: the next run offers the last run's
/// (MEASURED commands/setpt.htm: repeat the command and press Enter to accept the current
/// settings).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Options {
    set: [bool; 3],
    world: bool,
    copy: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            set: [true; 3],
            world: true,
            copy: false,
        }
    }
}

/// The options, and whether the selected control points are set and not whole objects.
#[derive(Default)]
pub(super) struct Session {
    o: Options,
    picked: Vec<([u8; 16], usize)>,
}

impl Session {
    pub(super) fn new(o: Options) -> Self {
        Self {
            o,
            picked: Vec::new(),
        }
    }

    pub(super) fn remembered(&self) -> Options {
        self.o
    }

    pub(super) fn options(&self) -> Vec<String> {
        let yn = |b: bool| if b { "Yes" } else { "No" };
        vec![
            format!("SetX={}", yn(self.o.set[0])),
            format!("SetY={}", yn(self.o.set[1])),
            format!("SetZ={}", yn(self.o.set[2])),
            format!("Align={}", if self.o.world { "World" } else { "CPlane" }),
            format!("Copy={}", yn(self.o.copy)),
        ]
    }

    pub(super) fn set(&mut self, option: &str, value: Option<String>) -> Result<(), String> {
        if option == "Align" {
            self.o.world = match value.as_deref().map(str::to_ascii_lowercase).as_deref() {
                Some("world") => true,
                Some("cplane") => false,
                None => !self.o.world,
                Some(v) => return Err(format!("Align: answer World or CPlane, not \"{v}\"")),
            };
            return Ok(());
        }
        let flag = match option {
            "SetX" => &mut self.o.set[0],
            "SetY" => &mut self.o.set[1],
            "SetZ" => &mut self.o.set[2],
            _ => &mut self.o.copy,
        };
        *flag = yes(value, *flag).ok_or(format!("{option} must be Yes or No"))?;
        Ok(())
    }
}

/// What becomes of one object.
enum New {
    Shape(Geometry),
    Moved(P3),
}

fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

impl App {
    /// Starts with the selected control points, else with the selected objects, else asks
    /// for objects.
    pub(super) fn set_pt_begin(&mut self, mut r: Running, ids: Vec<hd::Id>) -> Changed {
        if let Some(e) = self.edit_point_picked() {
            return self.curve_tool_end(format!("SetPt: {e}"), false);
        }
        r.set = ids;
        if !self.sel_points.is_empty() {
            r.set_pt.picked = self.sel_points.clone();
            r.set.clear();
            for (id, _) in &self.sel_points {
                if !r.set.contains(&hd::Id(*id)) {
                    r.set.push(hd::Id(*id));
                }
            }
        }
        r.first = r.set.first().copied();
        self.crv_tool = Some(r);
        self.ask_curve_tool();
        quiet()
    }

    /// The object `id` placed, `None` when it is there already, or why it cannot be.
    fn placed(
        &self,
        id: hd::Id,
        place: &Place,
        picked: &[([u8; 16], usize)],
    ) -> Result<Option<New>, String> {
        let mut on: Vec<usize> = picked
            .iter()
            .filter(|(k, _)| *k == id.0)
            .map(|(_, k)| *k)
            .collect();
        if self.cage_binding_of(id.0).is_some() {
            return Err("is a cage, whose objects would not follow".into());
        }
        let tolerance = self.model_tolerance();
        let g = self.geometry_of(id).ok_or("is gone")?;
        match g {
            Geometry::Curve(mut c) => {
                let n = c.cvs.len() / 4;
                // A periodic curve repeats its first control points at its end.
                if narwhal_pure_core::crv_seam::is_periodic(c.order, c.rational, &c.knots, &c.cvs) {
                    let step = n - (c.order - 1);
                    on = (0..n)
                        .filter(|k| on.iter().any(|i| i % step == k % step))
                        .collect();
                }
                let cvs = place.control_points(&c.cvs, (!picked.is_empty()).then_some(&on));
                if cvs == c.cvs {
                    return Ok(None);
                }
                if spread(&cvs, tolerance) == 0 {
                    return Err("would shrink to a point".into());
                }
                c.cvs = cvs;
                Ok(Some(New::Shape(Geometry::Curve(c))))
            }
            Geometry::Brep { mut faces, edges }
                if crate::authority::surface_object(&faces, &edges)
                    && self.trimmed_surface(&id.0).is_none() =>
            {
                let s = &mut faces[0].surface;
                let open = |d: usize| {
                    let k = &s.knots[d];
                    s.order[d] > 2 && k[0] != k[s.order[d] - 2]
                };
                if !picked.is_empty() && (open(0) || open(1)) {
                    return Err(
                        "is periodic or unclamped; its points are not set one by one".into(),
                    );
                }
                let cvs = place.control_points(&s.cvs, (!picked.is_empty()).then_some(&on));
                if cvs == s.cvs {
                    return Ok(None);
                }
                if spread(&cvs, tolerance) < 2 {
                    return Err("would shrink to a line or a point".into());
                }
                s.cvs = cvs;
                Ok(Some(New::Shape(Geometry::Brep { faces, edges })))
            }
            Geometry::Point(p) => {
                let q = place.point(p);
                Ok((q != p).then_some(New::Shape(Geometry::Point(q))))
            }
            Geometry::Instance(_) => {
                let doc = &self
                    .history
                    .authority
                    .as_ref()
                    .ok_or("has no document")?
                    .doc;
                let o = doc.object(id).ok_or("is gone")?;
                let m = o.geometry.instance.as_ref().ok_or("has no placement")?;
                let at = [m.xform[3], m.xform[7], m.xform[11]];
                let q = place.point(at);
                let by = [q[0] - at[0], q[1] - at[1], q[2] - at[2]];
                Ok((by != [0.0; 3]).then_some(New::Moved(by)))
            }
            _ => Err("is not a curve, an untrimmed surface, a point or a block instance".into()),
        }
    }

    /// Sets the coordinates to those of `to` and ends the command. A refusal changes
    /// nothing and leaves the location to be picked again.
    pub(super) fn set_pt_run(&mut self, to: P3) -> Changed {
        let r = self.crv_tool.as_ref().expect("running");
        let (ids, s) = (r.set.clone(), &r.set_pt);
        let (copy, picked) = (s.o.copy, s.picked.clone());
        let [_, x, y, z] = self.scene.camera().cplane;
        let place = Place {
            set: s.o.set,
            to,
            axes: (!s.o.world).then_some([x, y, z]),
        };
        if place.set == [false; 3] {
            let e = "SetPt: turn on SetX, SetY or SetZ first";
            return self.curve_tool_say(e.into(), false);
        }
        if to.iter().any(|v| !v.is_finite()) {
            return self.curve_tool_say("SetPt: that is not a location".into(), false);
        }
        let mut new = Vec::new();
        for id in &ids {
            match self.placed(*id, &place, &picked) {
                Ok(Some(n)) => new.push((*id, n)),
                Ok(None) => {}
                Err(e) => {
                    let name = self.label_of(*id);
                    let e = format!("SetPt: '{name}' {e}; nothing changed");
                    return self.curve_tool_say(e, false);
                }
            }
        }
        if new.is_empty() {
            return self.curve_tool_end("SetPt: already there; nothing changed".into(), false);
        }
        let n = new.len();
        if let Err(e) = self.set_pt_commit(new, copy) {
            return self.curve_tool_end(format!("SetPt: {e}"), false);
        }
        let what = if picked.is_empty() {
            count(ids.len(), "object")
        } else {
            count(picked.len(), "control point")
        };
        let copies = if copy {
            format!(
                " on {}",
                if n == 1 {
                    "a copy".into()
                } else {
                    format!("{n} copies")
                }
            )
        } else {
            String::new()
        };
        self.curve_tool_end(format!("SetPt: {what} set{copies}"), true)
    }

    fn set_pt_commit(&mut self, new: Vec<(hd::Id, New)>, copy: bool) -> Result<(), String> {
        let mut name = |_: &_| match copy {
            true => self.history.next_name("SetPt"),
            false => String::new(),
        };
        let names: Vec<String> = new.iter().map(&mut name).collect();
        let a = self.history.authority.as_mut().ok_or("no document")?;
        let said = |e: hd::Error| e.message().to_string();
        let whole = |(id, n): &(hd::Id, New)| match n {
            New::Moved(by) if !copy => Some((*id, crate::geom::translation(*by))),
            _ => None,
        };
        let moved: Vec<_> = new.iter().filter_map(whole).collect();
        let mut made = Vec::new();
        for ((id, n), name) in new.into_iter().zip(names) {
            let mut o = match n {
                New::Moved(by) => a
                    .doc
                    .transformed_object(id, &crate::geom::translation(by))
                    .map_err(said)?,
                New::Shape(g) => {
                    let old = a.doc.object(id).ok_or("no such object")?;
                    let attributes = old.attributes.clone();
                    let bytes = crate::authority::encode(&g)?;
                    let mut o = a.doc.new_object(bytes, attributes.layer).map_err(said)?;
                    o.attributes = attributes;
                    a.doc.with_geometry_user_text_of(o, old).map_err(said)?
                }
            };
            o.id = id;
            if copy {
                let twin = a.doc.duplicate_object(id).map_err(said)?;
                (o.id, o.attributes) = (twin.id, twin.attributes);
                o.attributes.name = name;
            }
            made.push(o);
        }
        a.step("SetPt", |t| {
            made.into_iter().try_for_each(|o| {
                if copy {
                    t.add_object(o).map(drop)
                } else {
                    t.replace_object(o)
                }
            })?;
            moved.iter().try_for_each(|(id, m)| t.object_moved(*id, m))
        })?;
        // The caller rebuilds the scene for a changed document, which clears the selection.
        self.scene.keep_after_rebuild = self.scene.selected_ids();
        self.history.refresh_all(&mut self.scene.doc)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};

    fn said(a: &App) -> String {
        a.hud.cmd.transcript().join("\n")
    }

    fn undos(a: &App) -> usize {
        let h = a.history.authority.as_ref();
        h.map_or(0, |h| h.doc.undo_count())
    }

    fn put(a: &mut App, g: Geometry) -> hd::Id {
        a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
        hd::Id(a.scene.doc.objects.last().unwrap().id)
    }

    /// Homogeneous control points of a curve, a surface or a point.
    fn cvs(a: &App, id: hd::Id) -> Vec<f64> {
        match a.geometry_of(id) {
            Some(Geometry::Curve(c)) => c.cvs,
            Some(Geometry::Brep { faces, .. }) => faces[0].surface.cvs.clone(),
            Some(Geometry::Point(p)) => vec![p[0], p[1], p[2], 1.0],
            g => panic!("{g:?}"),
        }
    }

    fn select(a: &mut App, ids: &[hd::Id]) {
        let at = |id: &hd::Id| a.scene.doc.objects.iter().position(|o| o.id == id.0);
        a.scene.selected = ids.iter().map(|id| at(id).unwrap() as u32).collect();
    }

    /// A rational curve whose control points are at z = 0, 1 and 3.
    fn bent(a: &mut App) -> hd::Id {
        put(
            a,
            Geometry::Curve(NurbsCurve {
                order: 3,
                knots: vec![0., 0., 1., 1.],
                cvs: vec![0.1, 0., 0., 1., 0.6, 1.4, 2., 2., 5., 0.3, 3., 1.],
                rational: true,
            }),
        )
    }

    fn surface(a: &mut App, at: impl Fn(usize) -> [f64; 4]) -> hd::Id {
        let face = crate::document::Face {
            surface: crate::document::NurbsSurface {
                order: [3, 3],
                count: [3, 3],
                knots: [vec![0., 0., 1., 1.], vec![0., 0., 1., 1.]],
                cvs: (0..9).flat_map(at).collect(),
                rational: false,
            },
            planar: false,
            outer_loop: Vec::new(),
            inner_loops: Vec::new(),
            uv_loops: Vec::new(),
        };
        put(
            a,
            Geometry::Brep {
                faces: vec![face],
                edges: Vec::new(),
            },
        )
    }

    /// Acceptance 1: SetZ alone puts every control point at z = 2 and leaves x, y and the
    /// weights to the last bit. Whole objects, one Undo step, attributes kept.
    #[test]
    fn set_pt_flattens_a_curve_to_one_z_in_one_undo() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let c = bent(&mut a);
        let s = surface(&mut a, |k| [(k / 3) as f64, (k % 3) as f64, k as f64, 1.0]);
        let (before, flat) = (cvs(&a, c), cvs(&a, s));
        typed(&mut a, "SetPt\n");
        assert_eq!(a.prompt(), "Select objects to set:");
        a.escape_for_test();
        select(&mut a, &[c]);
        typed(&mut a, "SetObjectName\nWave\n");
        select(&mut a, &[c, s]);
        let n = undos(&a);
        typed(&mut a, "SetPt\n");
        assert_eq!(
            a.prompt(),
            "Location to match ( SetX=Yes  SetY=Yes  SetZ=Yes  Align=World  Copy=No ):"
        );
        typed(&mut a, "SetX=No\nSetY\n7,8,2\n");
        assert!(a.crv_tool.is_none());
        let after = cvs(&a, c);
        for (p, q) in before.chunks(4).zip(after.chunks(4)) {
            assert_eq!([q[0], q[1], q[3]], [p[0], p[1], p[3]], "{}", said(&a));
            assert_eq!(q[2] / q[3], 2.0);
        }
        for (p, q) in flat.chunks(4).zip(cvs(&a, s).chunks(4)) {
            assert_eq!(q, [p[0], p[1], 2.0, 1.0]);
        }
        assert!(said(&a).ends_with("SetPt: 2 objects set"));
        assert_eq!(a.label_of(c), "Wave");
        assert_eq!((a.scene.selected.len(), undos(&a)), (2, n + 1));
        typed(&mut a, "Undo\n");
        assert_eq!((cvs(&a, c), cvs(&a, s)), (before, flat));
        // Set already: nothing changes, and there is no Undo step.
        typed(&mut a, "Redo\n");
        select(&mut a, &[c]);
        let n = undos(&a);
        typed(&mut a, "SetPt\nSetX=No\nSetY=No\n0,0,2\n");
        assert!(said(&a).ends_with("SetPt: already there; nothing changed"));
        assert_eq!(undos(&a), n);
    }

    /// Acceptance 2: in a CPlane turned 45 degrees about Z the control points share its x,
    /// and keep its y and z.
    #[test]
    fn set_pt_in_a_turned_cplane() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let c = bent(&mut a);
        let before = cvs(&a, c);
        let s = 0.5f64.sqrt();
        let (x, y) = ([s, s, 0.0], [-s, s, 0.0]);
        a.scene.camera_mut().cplane = [[3.0, 1.0, 0.5], x, y, [0.0, 0.0, 1.0]];
        select(&mut a, &[c]);
        typed(&mut a, "SetPt\nSetY=No\nSetZ=No\nAlign=CPlane\n4,-1,9\n");
        let along = |h: &[f64], d: P3| (0..3).map(|k| h[k] / h[3] * d[k]).sum::<f64>();
        let after = cvs(&a, c);
        assert_ne!(before, after, "{}", said(&a));
        for (p, q) in before.chunks(4).zip(after.chunks(4)) {
            assert!((along(q, x) - 3.0 * s).abs() < 1e-12);
            assert!((along(q, y) - along(p, y)).abs() < 1e-12);
            assert_eq!((q[2], q[3]), (p[2], p[3]));
        }
    }

    /// Acceptance 3: Copy=Yes leaves the original and its place in one Undo step.
    #[test]
    fn set_pt_copy_leaves_the_original() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let c = bent(&mut a);
        let p = put(&mut a, Geometry::Point([1., 2., 3.]));
        select(&mut a, &[c, p]);
        typed(&mut a, "SetObjectName\nWave\n");
        let (before, n) = (cvs(&a, c), undos(&a));
        select(&mut a, &[c, p]);
        typed(&mut a, "SetPt\nSetX=No\nCopy=Yes\n0,5,5\n");
        assert_eq!(a.scene.doc.objects.len(), 4, "{}", said(&a));
        assert!(said(&a).ends_with("SetPt: 2 objects set on 2 copies"));
        assert_eq!((cvs(&a, c), cvs(&a, p)), (before, vec![1., 2., 3., 1.]));
        let ids: Vec<_> = a.scene.doc.objects.iter().map(|o| hd::Id(o.id)).collect();
        let new: Vec<_> = ids.into_iter().filter(|i| *i != c && *i != p).collect();
        assert!(cvs(&a, new[0]).chunks(4).all(|h| h[2] == 5.0 * h[3]));
        assert_eq!(cvs(&a, new[1]), [1., 5., 5., 1.]);
        assert_ne!(a.label_of(new[0]), "Wave");
        assert_eq!(undos(&a), n + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 2);
    }

    /// Selected control points go one by one; a point that a periodic curve repeats goes
    /// with it.
    #[test]
    fn set_pt_sets_the_selected_control_points_only() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let c = bent(&mut a);
        let ring = [[0., 0.], [4., 0.], [5., 3.], [2., 6.], [-1., 3.]];
        let r = put(
            &mut a,
            Geometry::Curve(NurbsCurve {
                order: 4,
                knots: (-2..8).map(f64::from).collect(),
                cvs: (0..8)
                    .flat_map(|k| [ring[k % 5][0], ring[k % 5][1], 0., 1.])
                    .collect(),
                rational: false,
            }),
        );
        a.points_on = vec![c.0, r.0];
        a.sel_points = vec![(c.0, 1), (r.0, 1), (c.0, 2)];
        typed(&mut a, "SetPt\nSetX=No\nSetY=No\n0,0,-4\n");
        let z = |id: hd::Id| -> Vec<f64> { cvs(&a, id).chunks(4).map(|h| h[2] / h[3]).collect() };
        assert_eq!(z(c), [0., -4., -4.], "{}", said(&a));
        assert_eq!(z(r), [0., -4., 0., 0., 0., 0., -4., 0.]);
        assert!(said(&a).ends_with("SetPt: 3 control points set"));
    }

    /// A block instance moves as a whole by its insertion point.
    #[test]
    fn set_pt_moves_a_block_instance_by_its_insertion_point() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        a.ensure_authority().unwrap();
        let auth = a.history.authority.as_mut().unwrap();
        let plane = hd::annotation::AnnotationPlane::WORLD_XY;
        let block = auth
            .step("Block", |t| {
                let p = t.add_text("inside", None, &plane)?;
                Ok(t.create_block("Tag", [9., 8., 7.], &[p])?.1)
            })
            .unwrap();
        a.history.refresh(&mut a.scene.doc).unwrap();
        a.scene.rebuild();
        let at = |a: &App| {
            let doc = &a.history.authority.as_ref().unwrap().doc;
            let m = doc.object(block).unwrap().geometry.instance.clone();
            let m = m.unwrap().xform;
            [m[3], m[7], m[11]]
        };
        let from = at(&a);
        select(&mut a, &[block]);
        typed(&mut a, "SetPt\nSetX=No\n1,2,3\n");
        assert_eq!(at(&a), [from[0], 2., 3.], "{}", said(&a));
    }

    /// Refused by name, with nothing changed and the location asked for again.
    #[test]
    fn set_pt_refuses_by_name() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let c = bent(&mut a);
        let upright = surface(&mut a, |k| [(k / 3) as f64, 0.0, (k % 3) as f64, 1.0]);
        let mesh = put(
            &mut a,
            Geometry::Mesh {
                vertices: vec![[0.; 3], [1., 0., 0.], [0., 1., 0.]],
                triangles: vec![[0, 1, 2]],
            },
        );
        let (before, n) = (cvs(&a, c), undos(&a));
        let mut refused = |ids: &[hd::Id], input: &str, why: &str| {
            select(&mut a, ids);
            // The options are remembered between runs: each case starts from all Yes.
            typed(
                &mut a,
                &format!("SetPt\nSetX=Yes\nSetY=Yes\nSetZ=Yes\n{input}\n"),
            );
            assert!(said(&a).ends_with(why), "{why}: {}", said(&a));
            assert!(a.crv_tool.is_some(), "{why}");
            a.escape_for_test();
        };
        refused(&[c], "1,2,3", "would shrink to a point; nothing changed");
        refused(
            &[c, upright],
            "SetX=No\nSetY=No\n1,2,3",
            "would shrink to a line or a point; nothing changed",
        );
        refused(
            &[c, mesh],
            "SetX=No\n1,2,3",
            "is not a curve, an untrimmed surface, a point or a block instance; nothing changed",
        );
        refused(
            &[c],
            "SetX=No\nSetY=No\nSetZ=No\n1,2,3",
            "SetPt: turn on SetX, SetY or SetZ first",
        );
        refused(
            &[c],
            "Align=Moon",
            "Align: answer World or CPlane, not \"moon\"",
        );
        refused(&[c], "Copy=Maybe", "Copy must be Yes or No");
        refused(&[c], "1,nan,3", "SetPt: that is not a location");
        assert_eq!((cvs(&a, c), undos(&a)), (before, n));
        // A periodic surface goes as a whole, but not point by point.
        let tube = surface(&mut a, |k| {
            [(k / 3) as f64, (k % 2) as f64, (k % 3) as f64, 1.0]
        });
        a.history
            .modify(&mut a.scene.doc, &[tube.to_uuid_string()], |g| {
                let Geometry::Brep { faces, .. } = g else {
                    panic!("a surface")
                };
                faces[0].surface.knots[1] = vec![-1., 0., 1., 2.];
                Ok(())
            })
            .unwrap();
        a.scene.rebuild();
        a.scene.selected.clear();
        a.points_on = vec![tube.0];
        a.sel_points = vec![(tube.0, 0)];
        typed(&mut a, "SetPt\nSetX=No\nSetY=No\n1,2,3\n");
        assert!(said(&a).ends_with("its points are not set one by one; nothing changed"));
        a.escape_for_test();
        a.points_on.clear();
        a.sel_points.clear();
        select(&mut a, &[tube]);
        typed(&mut a, "SetPt\nSetX=No\nSetY=No\n1,2,3\n");
        assert!(cvs(&a, tube).chunks(4).all(|h| h[2] == 3.0), "{}", said(&a));
        // A cage: what it holds would not follow.
        a.scene.selected.clear();
        let line = c.to_uuid_string();
        typed(&mut a, &format!("CageEdit\n{line}\n\nBoundingBox\n\n\n\n"));
        let cage = hd::Id(a.scene.doc.objects.last().unwrap().id);
        assert!(a.cage_binding_of(cage.0).is_some(), "{}", said(&a));
        select(&mut a, &[cage]);
        typed(&mut a, "SetPt\nSetX=No\n1,2,3\n");
        assert!(said(&a).ends_with("is a cage, whose objects would not follow; nothing changed"));
    }

    /// The options are remembered for the session: the next run offers the last run's.
    #[test]
    fn set_pt_remembers_its_options() {
        let mut a = app();
        let c = bent(&mut a);
        select(&mut a, &[c]);
        typed(&mut a, "SetPt\nSetX=No\nSetY=No\nAlign=CPlane\n0,0,3\n");
        assert!(a.crv_tool.is_none(), "{}", said(&a));
        select(&mut a, &[c]);
        typed(&mut a, "SetPt\n");
        assert_eq!(
            a.prompt(),
            "Location to match ( SetX=No  SetY=No  SetZ=Yes  Align=CPlane  Copy=No ):"
        );
    }

    impl App {
        fn escape_for_test(&mut self) {
            self.key(crate::app::Key::Esc, 0, "");
            assert!(self.crv_tool.is_none());
        }
    }
}
