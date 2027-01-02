//! SPDX-License-Identifier: GPL-3.0-or-later
//! Selected faces, edges and vertices for an MCP client (#83): the index a part goes out
//! with is the one `narwhal.sub_objects` has for the same geometry.
use super::ai_events_tests::{ask, linked, reply, Fake};
use super::tests::typed;
use super::App;
use crate::document::Geometry;
use crate::exact::{Source, P3};
use crate::snap;
use narwhal_host_select::PartKind;
use serde_json::{json, Value};

struct Client {
    app: App,
    pipe: Fake,
    seq: u64,
}

impl Client {
    fn with(recipe: Value) -> Self {
        let (mut app, pipe) = linked();
        let solid = Geometry::Solid(Source::Recipe(recipe.to_string()));
        app.history.add(&mut app.scene.doc, solid).unwrap();
        app.scene.rebuild();
        app.scene
            .camera_mut()
            .zoom_extents([-2.0, -2.0, -2.0], [6.0, 6.0, 6.0]);
        app.sync();
        Client { app, pipe, seq: 0 }
    }
    fn call(&mut self, tool: &str, args: Value) -> Value {
        self.seq += 1;
        ask(&self.pipe, self.seq, tool, args);
        self.app.automation_frame();
        reply(&self.pipe).expect("a reply in the same frame")
    }
    fn components(&mut self) -> Vec<Value> {
        let r = self.call("narwhal.components", json!({}));
        assert_eq!(r["available"], true, "{r}");
        r["components"].as_array().unwrap().clone()
    }
    /// The row of `narwhal.sub_objects` that a component names, if it is still current.
    fn row(&mut self, c: &Value) -> Value {
        assert_eq!(c["available"], true, "{c}");
        let kind = c["kind"].as_str().unwrap();
        let offset = c["index"].as_u64().unwrap() - 1;
        let page = self.call(
            "narwhal.sub_objects",
            json!({"object_id":c["object_id"],"kind":kind,"offset":offset,"limit":1}),
        );
        assert_eq!(page["source_revision"], c["source_revision"], "{page}");
        let row = page[kind][0].clone();
        assert_eq!(row["index"], c["index"]);
        row
    }
}

fn point(v: &Value) -> P3 {
    serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("{v}: {e}"))
}

fn near(a: P3, b: P3) -> bool {
    (0..3).all(|i| (a[i] - b[i]).abs() < 1e-6)
}

/// A cone: its apex edge has no length and is not drawn, so the drawn edges do not count
/// the way the kernel's do.
#[test]
fn every_selected_part_has_the_kernel_index_of_what_is_drawn() {
    let mut c = Client::with(json!({"kind":"cone","radius":2,"height":4}));
    let scene = crate::mouse::scene(&c.app.scene, false, &[]);
    let parts = &scene.objects[0].parts;
    let id = c.app.scene.doc.objects[0].id;
    c.app.sel_parts = parts
        .iter()
        .map(|p| (u128::from_le_bytes(id), p.kind, p.index))
        .collect();
    let read = c.components();
    assert_eq!(read.len(), parts.len());
    let mut count = [0; 3];
    for (part, named) in parts.iter().zip(&read) {
        assert_eq!(
            named["object_id"],
            c.app.scene.doc.objects[0].id_string().as_str()
        );
        let row = c.row(named);
        match part.kind {
            PartKind::Vertex => {
                count[0] += 1;
                assert_eq!(named["kind"], "vertices");
                assert!(near(point(&row["point"]), part.display.points[0]), "{row}");
            }
            PartKind::Edge => {
                count[1] += 1;
                assert_eq!(named["kind"], "edges");
                let line = &part.display.polylines[0];
                let ends = [line[0], line[line.len() - 1]];
                let (s, e) = (point(&row["start"]), point(&row["end"]));
                assert!(
                    (near(s, ends[0]) && near(e, ends[1]))
                        || (near(s, ends[1]) && near(e, ends[0])),
                    "{row} {ends:?}"
                );
                // The rim is a circle and the seam a line.
                let rim = near(ends[0], ends[1]);
                assert_eq!(row["type"], if rim { "CIRCLE" } else { "LINE" }, "{row}");
            }
            PartKind::Face => {
                count[2] += 1;
                assert_eq!(named["kind"], "faces");
                let flat = part.display.triangles.iter().flatten().all(|p| p[2] == 0.0);
                assert_eq!(row["type"], if flat { "PLANE" } else { "CONE" }, "{row}");
            }
        }
    }
    assert!(count.iter().all(|n| *n >= 2), "{count:?}");
}

#[test]
fn a_picked_face_is_named_until_its_shape_changes() {
    let mut c = Client::with(json!({"kind":"box","dx":4,"dy":4,"dz":4}));
    assert_eq!(c.components(), Vec::<Value>::new());
    let (x, y) = snap::project(c.app.scene.camera(), [2.0, 2.0, 4.0]).unwrap();
    c.app.click_with(x, y, true, true);
    let before = c.components();
    assert_eq!(before.len(), 1, "{before:?}");
    let row = c.row(&before[0]);
    assert_eq!(row["type"], "PLANE");
    assert_eq!(c.components(), before, "the same while nothing changes");

    // The object moves: the part is still selected, and its old pin is stale.
    let picked = std::mem::take(&mut c.app.sel_parts);
    c.app.scene.selected = vec![0];
    typed(&mut c.app, "Move\n0,0,0\n1,0,0\n");
    c.app.scene.selected.clear();
    c.app.sel_parts.clone_from(&picked);
    let after = c.components();
    assert_eq!(after[0]["index"], before[0]["index"]);
    assert_ne!(after[0]["source_revision"], before[0]["source_revision"]);
    typed(&mut c.app, "Undo\n");
    c.app.sel_parts = picked;
    assert_eq!(c.components(), before, "Undo brings the shape back");
}

/// A polysurface counts its parts as its own file record does, which is not the kernel's
/// order: no index is given.
#[test]
fn a_polysurface_part_has_a_code_and_no_index() {
    let mut c = Client::with(json!({"kind":"box","dx":1,"dy":1,"dz":1}));
    let id = c.app.scene.doc.objects[0].id;
    c.app.sel_parts = vec![(u128::from_le_bytes(id), PartKind::Face, 99)];
    let gone = c.components();
    assert_eq!(gone[0]["code"], "sub_object_not_found", "{gone:?}");
    assert!(gone[0].get("index").is_none());

    c.app.scene.doc.objects[0].geometry = Geometry::Brep {
        faces: Vec::new(),
        edges: Vec::new(),
    };
    c.app.sel_parts = vec![(u128::from_le_bytes(id), PartKind::Face, 0)];
    let r = c.components();
    assert_eq!(r[0]["code"], "exact_geometry_required", "{r:?}");
    assert!(r[0].get("index").is_none());
}
