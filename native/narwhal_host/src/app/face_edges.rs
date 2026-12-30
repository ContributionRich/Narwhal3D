//! SPDX-License-Identifier: GPL-3.0-or-later
//! FilletEdge / ChamferEdge `FaceEdges`: a picked face adds its boundary edges to the edge
//! set, except seams and tangent edges.
//!
//! OURS: a tangent edge is one whose two faces meet G1 within the document angle tolerance.

use super::{App, Changed, Geometry};
use narwhal_command_core::engine::{Input, BEVEL_OP_ADD, BEVEL_OP_END_QUERY};
use narwhal_pure_core::bevel_options::plan_face_edges;

impl App {
    /// FilletEdge / ChamferEdge waiting for the face of `FaceEdges`.
    pub(super) fn picking_bevel_face(&self) -> bool {
        // `BevelStateSnapshot::pick` 1 is the face query.
        matches!(
            self.runner.active_name(),
            Some("FilletEdge" | "ChamferEdge")
        ) && self.runner.bevel_state().is_some_and(|b| b.pick == 1)
    }

    /// The boundary edges of the 1-based `face` of the solid `name` that FaceEdges selects.
    fn bevel_face_edges(&self, name: &str, face: u32) -> Result<Vec<u32>, String> {
        let source = self
            .scene
            .doc
            .objects
            .iter()
            .find_map(|o| match &o.geometry {
                Geometry::Solid(s) if o.id_string() == name => Some(s),
                _ => None,
            })
            .ok_or("the solid is no longer in the document")?;
        let degrees = self
            .history
            .authority
            .as_ref()
            .map_or(1.0, |a| a.doc.angle_tolerance_degrees());
        let Some((count, edges)) = crate::exact::face_edges(source, face, degrees.to_radians())?
        else {
            return Err("that face is not part of the solid".into());
        };
        let (ids, flags): (Vec<u32>, Vec<u32>) = edges.into_iter().unzip();
        let valid: Vec<u32> = (1..=count).collect();
        plan_face_edges(&ids, &flags, &valid, &[])
            .map(|plan| plan.merged)
            .map_err(|e| format!("the face's edges could not be planned ({e})"))
    }

    pub(super) fn bevel_face_click(&mut self, x: f64, y: f64) -> Changed {
        let command = self.runner.active_name().unwrap_or_default().to_owned();
        let say = |app: &mut App, text: String| {
            app.hud.cmd.message(format!("{command}: {text}"));
            Changed {
                redraw: true,
                ..Default::default()
            }
        };
        let Some((name, face)) = self.face_at(x, y) else {
            return say(self, "there is no face of a solid under the cursor".into());
        };
        let edges = match self.bevel_face_edges(&name, face) {
            Ok(edges) => edges,
            Err(e) => return say(self, e),
        };
        if edges.is_empty() {
            return say(self, "that face has only seam or tangent edges".into());
        }
        // command_core takes one [edge id, op, 0] at a time, with the owner as the selection,
        // and refuses another object's edge before it changes anything.
        self.runner.selection = vec![name];
        for edge in edges {
            let mut step = self.runner.feed(Input::Point([
                f64::from(edge),
                f64::from(BEVEL_OP_ADD),
                0.0,
            ]));
            if step.messages.iter().any(|m| m.contains(" belongs to ")) {
                for message in &mut step.messages {
                    for (k, o) in self.scene.doc.objects.iter().enumerate() {
                        *message = message.replace(&o.id_string(), &self.object_display_name(k));
                    }
                }
                return self.log(step);
            }
        }
        let step = self
            .runner
            .feed(Input::Point([0.0, f64::from(BEVEL_OP_END_QUERY), 0.0]));
        self.log(step)
    }
}

#[cfg(all(test, feature = "exact"))]
mod tests {
    use super::super::tests::{four_views, typed};
    use super::*;
    use crate::snap;

    const BOX: &str = r#"{"kind":"box","dx":10,"dy":10,"dz":10}"#;
    const TOP: usize = 0;
    const FRONT: usize = 2;

    fn add(a: &mut App, recipe: &str) -> String {
        let solid = Geometry::Solid(crate::exact::Source::Recipe(recipe.into()));
        let name = a.history.add(&mut a.scene.doc, solid).unwrap();
        a.scene.rebuild();
        a.sync();
        name
    }

    fn with_solid(recipe: &str) -> App {
        let mut a = four_views();
        add(&mut a, recipe);
        a
    }

    fn click(a: &mut App, view: usize, p: [f64; 3]) {
        let (x, y) = snap::project(&a.scene.views[view].camera, p).unwrap();
        a.click(x, y);
    }

    fn said(a: &App) -> String {
        a.hud.cmd.transcript().join("\n")
    }

    fn selected(a: &App) -> Vec<u64> {
        let edges = a.runner.bevel_state().expect("a bevel session").edges;
        edges.iter().map(|e| e[0] as u64).collect()
    }

    /// The two end points of each of `ids` on the solid `recipe`.
    fn ends(recipe: &str, ids: &[u64]) -> Vec<[[f64; 3]; 2]> {
        let q = format!(r#"{{"a":{recipe},"edges":{ids:?}}}"#);
        let v = crate::exact::bevel_edge_targets(&q).unwrap();
        serde_json::from_value(v["edge_endpoints"].clone()).unwrap()
    }

    /// Whether every edge of `ids` has both ends where coordinate `axis` is `at`.
    fn all_on(recipe: &str, ids: &[u64], axis: usize, at: f64) -> bool {
        ends(recipe, ids)
            .iter()
            .flatten()
            .all(|p| (p[axis] - at).abs() < 1e-6)
    }

    fn recipe_of(a: &App) -> String {
        let [o] = a.scene.doc.objects.as_slice() else {
            panic!("{}", said(a))
        };
        let Geometry::Solid(crate::exact::Source::Recipe(j)) = &o.geometry else {
            panic!("{:?}", o.geometry)
        };
        j.clone()
    }

    /// `(GeomAbs surface type, face count)`: PLANE 0, CYLINDER 1.
    fn types(recipe: &str) -> Vec<(u32, usize)> {
        let source = crate::exact::Source::Recipe(recipe.into());
        let d = crate::exact::tessellate("t", &source, 0.001).unwrap();
        let mut m = std::collections::BTreeMap::new();
        for f in &d.faces {
            *m.entry(f.surface_type).or_insert(0) += 1;
        }
        m.into_iter().collect()
    }

    /// Volume of a planar-faced solid (its triangulation is the solid itself).
    fn planar_volume(recipe: &str) -> f64 {
        let source = crate::exact::Source::Recipe(recipe.into());
        let d = crate::exact::tessellate("t", &source, 0.001).unwrap();
        let mut v = 0.0;
        for f in &d.faces {
            for t in &f.triangles {
                let [a, b, c] = t.map(|i| f.vertices[i as usize]);
                v += a[0] * (b[1] * c[2] - b[2] * c[1])
                    + a[1] * (b[2] * c[0] - b[0] * c[2])
                    + a[2] * (b[0] * c[1] - b[1] * c[0]);
            }
        }
        v / 6.0
    }

    /// Every edge of the exact solid is used by two faces.
    fn airtight(recipe: &str) -> bool {
        let bytes = crate::exact::replay(recipe).unwrap();
        extern "C" {
            fn narwhal_geometry_core_edge_face_counts_v1(
                data: *const u8,
                length: usize,
                out: *mut u32,
                capacity: usize,
            ) -> i64;
        }
        let mut counts = [0u32; 64];
        let n = unsafe {
            narwhal_geometry_core_edge_face_counts_v1(
                bytes.as_ptr(),
                bytes.len(),
                counts.as_mut_ptr(),
                counts.len(),
            )
        };
        assert!(n > 0 && n <= 64, "{n}");
        counts[..n as usize].iter().all(|c| *c == 2)
    }

    /// FaceEdges on the top face of the plain box, then Enter twice.
    fn bevel_top(command: &str) -> App {
        let mut a = with_solid(BOX);
        typed(&mut a, &format!("{command}\nFaceEdges\n"));
        click(&mut a, TOP, [3.0, 4.0, 10.0]);
        let ids = selected(&a);
        assert_eq!(ids.len(), 4, "{}", said(&a));
        assert!(all_on(BOX, &ids, 2, 10.0), "{:?}", ends(BOX, &ids));
        assert!(a.picking_edges(), "back at edge selection: {}", said(&a));
        typed(&mut a, "\n\n");
        a
    }

    #[test]
    fn faceedges_fillets_the_four_top_edges_in_one_undo_step() {
        let mut a = bevel_top("FilletEdge");
        let made = recipe_of(&a);
        let v: serde_json::Value = serde_json::from_str(&made).unwrap();
        assert_eq!(v["kind"], "fillet", "{}", said(&a));
        assert_eq!(v["a"]["kind"], "box");
        assert_eq!(v["edges"].as_array().map(Vec::len), Some(4));
        // MEASURED: six planes and four cylinders, which meet in mitred corners (no
        // sphere or spline corner patch).
        assert_eq!(types(&made), [(0, 6), (1, 4)]);
        assert!(airtight(&made));
        // DERIVED (the default radius 1): below z = 9 the 10 x 10 x 9 block; above it each
        // horizontal section is the square shrunk by d = 1 - sqrt(1 - t^2) on every side
        // (mitred corners), so V = 900 + int_0^1 (8 + 2 sqrt(1 - t^2))^2 dt = 2900/3 + 8 pi.
        {
            let auth = a.history.authority.as_ref().unwrap();
            let id = narwhal_host_document::Id(a.scene.doc.objects[0].id);
            let m = narwhal_host_document::Master::measure(auth.doc.exact_shape_of(id).unwrap())
                .unwrap();
            let v = m.summary["volume"].as_f64().unwrap();
            let want = 2900.0 / 3.0 + 8.0 * std::f64::consts::PI;
            assert!(
                (v - want).abs() < 1e-6 * want,
                "filleted box volume {v}, want {want}"
            );
        }

        typed(&mut a, "Undo\n");
        assert_eq!(recipe_of(&a), BOX, "{}", said(&a));
        typed(&mut a, "Redo\n");
        assert_eq!(recipe_of(&a), made, "{}", said(&a));

        let dir = std::env::temp_dir().join(format!("faceedges-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for extension in ["3dm", "narwhal"] {
            let path = dir.join(format!("filleted.{extension}"));
            a.history.authority.as_mut().unwrap().save(&path).unwrap();
            let (opened, _, lost) = crate::authority::Authority::open_reported(&path).unwrap();
            assert!(lost.is_empty(), "{lost:?}");
            let id = narwhal_host_document::Id(a.scene.doc.objects[0].id);
            let saved = opened.doc.object(id).unwrap();
            assert_eq!(saved.geometry.recipe(), Some(made.as_str()));
            let master = saved.master.as_ref().expect("an exact master");
            let source = crate::exact::Source::Master(master.bintools.to_vec());
            let d = crate::exact::tessellate("t", &source, 0.01).unwrap();
            let mut t: Vec<u32> = d.faces.iter().map(|f| f.surface_type).collect();
            t.sort_unstable();
            assert_eq!(t, [0, 0, 0, 0, 0, 0, 1, 1, 1, 1], "{extension}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// #1704: FromTwoPoints 2 units apart gives the same exact fillet (recipe, face types,
    /// volume) as NextRadius=2; Enter at its prompt keeps the radius; ChamferEdge does not
    /// take it.
    #[test]
    fn fillet_from_two_points_equals_the_typed_radius() {
        let run = |setup: &str, points: &[&str]| {
            let mut a = with_solid(BOX);
            typed(&mut a, &format!("FilletEdge\n{setup}\n"));
            for (k, p) in points.iter().enumerate() {
                let want = if k == 0 {
                    "First point of radius:"
                } else {
                    "Second point of radius:"
                };
                assert_eq!(a.hud.prompt.as_deref(), Some(want), "{}", said(&a));
                typed(&mut a, &format!("{p}\n"));
            }
            typed(&mut a, "FaceEdges\n");
            click(&mut a, TOP, [3.0, 4.0, 10.0]);
            typed(&mut a, "\n\n");
            a
        };
        let two = run("FromTwoPoints", &["1,1,0", "1,3,0"]);
        let typed_radius = run("NextRadius=2", &[]);
        let (made, want) = (recipe_of(&two), recipe_of(&typed_radius));
        let v: serde_json::Value = serde_json::from_str(&made).unwrap();
        assert_eq!(v["size"], 2.0, "{}", said(&two));
        assert_eq!(made, want);
        assert_eq!(types(&made), [(0, 6), (1, 4)]);
        assert!(airtight(&made));
        let mut b = with_solid(BOX);
        typed(&mut b, "FilletEdge\nFromTwoPoints\n\n");
        assert!(said(&b).contains("FilletEdge: FromTwoPoints cancelled"));
        assert!(b.picking_edges());
        typed(&mut b, "FromTwoPoints\n4,4,4\n4,4,4\n");
        assert!(said(&b).contains("the two points are the same; pick another"));
        assert_eq!(b.hud.prompt.as_deref(), Some("Second point of radius:"));
    }

    #[test]
    fn faceedges_chamfers_the_four_top_edges() {
        let a = bevel_top("ChamferEdge");
        let made = recipe_of(&a);
        assert_eq!(types(&made), [(0, 10)], "{}", said(&a));
        assert!(airtight(&made));
        let volume = planar_volume(&made);
        assert!((volume - 2944.0 / 3.0).abs() < 1e-9, "{volume}");
    }

    #[test]
    fn faceedges_leaves_out_a_tangent_edge() {
        let ids: Vec<u64> = (1..=12).collect();
        let top_front: Vec<u64> = ids
            .iter()
            .zip(ends(BOX, &ids))
            .filter(|(_, e)| e.iter().all(|p| p[1] == 0.0 && p[2] == 10.0))
            .map(|(id, _)| *id)
            .collect();
        assert_eq!(top_front.len(), 1);
        let base = format!(r#"{{"kind":"fillet","size":2,"edges":{top_front:?},"a":{BOX}}}"#);
        assert_eq!(types(&base), [(0, 6), (1, 1)]);
        let mut a = with_solid(&base);
        typed(&mut a, "FilletEdge\nFaceEdges\n");
        click(&mut a, FRONT, [3.0, 0.0, 4.0]);
        let picked = selected(&a);
        assert_eq!(picked.len(), 3, "{}", said(&a));
        assert!(all_on(&base, &picked, 1, 0.0));
        // The front face's top edge (z = 8) is the one shared with the fillet face.
        assert!(ends(&base, &picked)
            .iter()
            .all(|e| !e.iter().all(|p| (p[2] - 8.0).abs() < 1e-6)));
    }

    #[test]
    fn faceedges_uses_the_document_angle_tolerance() {
        let mut a = with_solid(BOX);
        // The box's faces meet at 90 degrees: tangent only to a tolerance beyond that.
        let doc = &mut a.history.authority.as_mut().unwrap().doc;
        let mut t = doc.begin("Tolerance");
        t.set_angle_tolerance_degrees(95.0).unwrap();
        assert!(t.commit());
        typed(&mut a, "FilletEdge\nFaceEdges\n");
        click(&mut a, TOP, [3.0, 4.0, 10.0]);
        assert_eq!(selected(&a), Vec::<u64>::new(), "{}", said(&a));
        assert!(
            said(&a).contains("only seam or tangent edges"),
            "{}",
            said(&a)
        );
    }

    #[test]
    fn faceedges_refuses_a_face_of_another_object_by_name() {
        let mut a = with_solid(BOX);
        add(
            &mut a,
            r#"{"kind":"box","dx":5,"dy":5,"dz":10,"xform":[1,0,0,-8,0,1,0,0,0,0,1,0,0,0,0,1]}"#,
        );
        let (first, second) = (a.object_display_name(0), a.object_display_name(1));
        typed(&mut a, "FilletEdge\nFaceEdges\n");
        click(&mut a, TOP, [3.0, 4.0, 10.0]);
        let before = selected(&a);
        assert_eq!(before.len(), 4, "{}", said(&a));
        typed(&mut a, "FaceEdges\n");
        click(&mut a, TOP, [-5.0, 2.0, 10.0]);
        assert_eq!(selected(&a), before, "{}", said(&a));
        let last = a.hud.cmd.transcript().last().unwrap().clone();
        assert!(
            last.contains(&format!("belongs to {second}"))
                && last.ends_with(&format!("belongs to {first}")),
            "{last}"
        );
        // The face query stays open for another pick.
        assert!(a.picking_bevel_face());
    }
}
