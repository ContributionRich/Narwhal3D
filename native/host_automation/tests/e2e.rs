// SPDX-License-Identifier: GPL-3.0-or-later
//! End to end: MCP tool calls framed exactly as the MCP server sends them, through
//! automation_core's `host_service::Service`, into `HostAutomation` and a headless
//! `host_document::Document`. Needs the openNURBS glue (NARWHAL_OPENNURBS_TREE/BUILD).

use narwhal_automation::host_service::{Channel, Outcome, READY_PREFIX, Service};
use narwhal_host_automation::{HostAutomation, HostFacts, Produced, Producer, ReviewKind, Solid};
use narwhal_host_document::{Document, Id, MASTER_KEY, RECIPE_KEY, REPRESENTATION_KEY};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::Instant;

const S: &str = "0123456789abcdef0123456789abcdef";

fn require_opennurbs() -> bool {
    if narwhal_host_document::opennurbs_available() {
        return true;
    }
    assert!(
        std::env::var_os("NARWHAL_HOSTDOC_REQUIRE_OPENNURBS").is_none(),
        "openNURBS glue required but not built"
    );
    eprintln!("skipped: openNURBS glue not built");
    false
}

#[derive(Default)]
struct Pipe {
    incoming: VecDeque<u8>,
    sent: Vec<u8>,
}
#[derive(Clone, Default)]
struct Fake(Rc<RefCell<Pipe>>);
impl Channel for Fake {
    fn recv(&mut self, buf: &mut [u8]) -> std::io::Result<Option<usize>> {
        let mut p = self.0.borrow_mut();
        if p.incoming.is_empty() {
            return Ok(None);
        }
        let n = buf.len().min(p.incoming.len());
        for slot in buf.iter_mut().take(n) {
            *slot = p.incoming.pop_front().unwrap();
        }
        Ok(Some(n))
    }
    fn send(&mut self, buf: &[u8]) -> std::io::Result<Option<usize>> {
        self.0.borrow_mut().sent.extend_from_slice(buf);
        Ok(Some(buf.len()))
    }
    fn eof(&mut self) -> std::io::Result<bool> {
        Ok(false)
    }
}

/// TEST producer: an exact openNURBS box brep (ON_BrepBox, 6 planar faces) from
/// host_document's fixture, scaled/moved exactly to the request. Real exact geometry,
/// not a stand-in mesh; the host supplies its own kernel in production.
struct FixtureBoxes {
    doc: Document,
    box_id: Id,
    _dir: Scratch,
}
impl FixtureBoxes {
    fn new() -> Self {
        let dir = Scratch::new("boxes");
        let path = dir.0.join("fixture.3dm");
        narwhal_host_document::testing::write_fixture(&path).unwrap();
        let mut doc = Document::open_3dm(&path).unwrap();
        let box_id = doc
            .objects()
            .find(|o| o.attributes.name == "box")
            .unwrap()
            .id;
        // Not an OCCT master here: drop the master/representation tags (honesty).
        for key in [MASTER_KEY, REPRESENTATION_KEY, RECIPE_KEY] {
            let o = doc.with_geometry_user_string(box_id, key, None).unwrap();
            let mut tx = doc.begin("strip");
            tx.replace_object(o).unwrap();
            tx.commit();
        }
        FixtureBoxes {
            doc,
            box_id,
            _dir: dir,
        }
    }
}
impl Producer for FixtureBoxes {
    fn supports(&self, solid: &str) -> bool {
        solid == "box"
    }
    fn solid(&mut self, _: &Document, solid: Solid, layer: Id) -> Result<Produced, &'static str> {
        let Solid::Box { origin, size } = solid else {
            return Err("native_solid_kernel_unavailable");
        };
        // The fixture box spans [0,10]^3.
        let mut m = [0.0; 16];
        for i in 0..3 {
            m[i * 4 + i] = size[i] / 10.0;
            m[i * 4 + 3] = origin[i];
        }
        m[15] = 1.0;
        let moved = self
            .doc
            .transformed_object(self.box_id, &m)
            .map_err(|_| "box_failed")?;
        let mut o = self
            .doc
            .duplicate_object(self.box_id)
            .map_err(|_| "box_failed")?;
        o.geometry = moved.geometry;
        o.attributes.layer = layer;
        o.attributes.mode = 0;
        o.attributes.visible = true;
        Ok(Produced {
            object: o,
            volume: size[0] * size[1] * size[2],
        })
    }
}

struct Scratch(std::path::PathBuf);
impl Scratch {
    fn new(tag: &str) -> Self {
        let p = std::env::temp_dir().join(format!(
            "nha-test-{tag}-{}-{}",
            std::process::id(),
            Id::new_random().to_uuid_string()
        ));
        std::fs::create_dir_all(&p).unwrap();
        Scratch(p)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Rig {
    pipe: Fake,
    service: Service<Fake>,
    auto: HostAutomation,
    doc: Document,
    facts: HostFacts,
    seq: u64,
}

impl Rig {
    fn new(modeling: bool) -> Self {
        let doc = Document::new().unwrap();
        let mut auto = HostAutomation::new("0.37-test", S, modeling).unwrap();
        auto.set_producer(Box::new(FixtureBoxes::new()));
        let pipe = Fake::default();
        let service = Service::new(pipe.clone(), S, auto.tools(), Instant::now()).unwrap();
        let facts = HostFacts {
            ui_ready: true,
            title: "Untitled".into(),
            current_layer: Some(doc.layers()[0].id),
            ..Default::default()
        };
        let mut rig = Rig {
            pipe,
            service,
            auto,
            doc,
            facts,
            seq: 0,
        };
        rig.frame();
        let ready = format!("{READY_PREFIX}{S}\n");
        assert_eq!(
            std::mem::take(&mut rig.pipe.0.borrow_mut().sent),
            ready.as_bytes()
        );
        rig
    }
    fn frame(&mut self) {
        self.auto.pump(
            &mut self.service,
            &mut self.doc,
            &self.facts,
            Instant::now(),
        );
    }
    /// One MCP tool call as the server frames it; returns ("result"|"error", value).
    fn call(&mut self, tool: &str, args: Value) -> (String, Value) {
        self.seq += 1;
        let line =
            json!({"session":S,"seq":self.seq,"tool":tool,"arguments":args}).to_string() + "\n";
        self.pipe.0.borrow_mut().incoming.extend(line.as_bytes());
        for _ in 0..64 {
            self.frame();
            if self.pipe.0.borrow().sent.ends_with(b"\n") {
                break;
            }
        }
        let sent = std::mem::take(&mut self.pipe.0.borrow_mut().sent);
        assert!(sent.is_ascii(), "replies are ASCII");
        let reply: Value = serde_json::from_slice(&sent)
            .unwrap_or_else(|_| panic!("one reply for {tool}: {sent:?}"));
        assert_eq!(reply["session"], S);
        assert_eq!(reply["seq"], self.seq);
        if let Some(e) = reply.get("error") {
            return ("error".into(), e.clone());
        }
        ("result".into(), reply["result"].clone())
    }
    fn ok(&mut self, tool: &str, args: Value) -> Value {
        let (kind, v) = self.call(tool, args);
        assert_eq!(kind, "result", "{tool} -> {v}");
        v
    }
    fn err(&mut self, tool: &str, args: Value) -> String {
        let (kind, v) = self.call(tool, args);
        assert_eq!(kind, "error", "{tool} -> {v}");
        v.as_str().unwrap().to_string()
    }
    /// Request -> local approval -> poll, as a person approving the card would.
    fn model(&mut self, request_id: &str, batch: Value, approve: bool) -> Value {
        let staged = self.ok(
            "narwhal.model",
            json!({"request_id":request_id,"batch":batch}),
        );
        assert_eq!(staged["status"], "awaiting_local_review", "{staged}");
        assert_eq!(self.auto.pending_review().unwrap().request_id, request_id);
        let pending = self.ok("narwhal.model_result", json!({"request_id":request_id}));
        assert_eq!(pending["status"], "pending", "{pending}");
        self.auto
            .decide(&mut self.doc, &self.facts, approve)
            .unwrap();
        let done = self.ok("narwhal.model_result", json!({"request_id":request_id}));
        assert_eq!(done["status"], "finished", "{done}");
        done["result"].clone()
    }
    fn objects(&mut self) -> Vec<Value> {
        self.ok("narwhal.objects", json!({"offset":0,"limit":32}))["objects"]
            .as_array()
            .unwrap()
            .clone()
    }
}

fn step(id: &str, name: &str, publish: bool, replace: Value, action: Value) -> Value {
    json!({"label":name,"steps":[{"id":id,"name":name,"publish":publish,"replace":replace,"action":action}]})
}

#[test]
fn create_box_list_move_undo_delete_by_uuid() {
    if !require_opennurbs() {
        return;
    }
    let mut r = Rig::new(true);
    assert_eq!(
        r.ok("narwhal.document_summary", json!({}))["object_count"],
        0
    );

    // create box
    let result = r.model(
        "box1",
        step(
            "b",
            "Box",
            true,
            Value::Null,
            json!({"op":"box","origin":[1,2,3],"size":[4,5,6]}),
        ),
        true,
    );
    assert_eq!(result["is_error"], false, "{result}");
    let fact = &result["output"]["objects"][0];
    assert_eq!(fact["solid"], true);
    assert_eq!(fact["airtight"], true);
    assert_eq!(fact["volume"], 120.0);
    assert_eq!(fact["type"], "Brep");
    assert_eq!(fact["bounds"], json!([[1.0, 2.0, 3.0], [5.0, 7.0, 9.0]]));
    let id = fact["object_id"].as_str().unwrap().to_string();
    assert_eq!(r.doc.undo_count(), 1, "one Undo record per batch");

    // list
    let rows = r.objects();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["object_id"], id.as_str());
    assert_eq!(rows[0]["name"], "Box");
    assert_eq!(rows[0]["storage_type"], "Brep");
    assert_eq!(rows[0]["geometry_source"], "document_geometry");
    let summary = r.ok("narwhal.object_summary", json!({"object_id":id}));
    assert_eq!(summary["layer_index"], 0);
    assert_eq!(summary["revision_token"], Value::Null);

    // move (replace = its UUID: edit in place)
    let result = r.model("move1", step("m", "Moved box", true, json!(id),
        json!({"op":"transform","source":id,"translation":[10,0,0],"scale":[1,1,1],"center":[0,0,0],
               "rotation_degrees":0,"axis":[0,0,1]})), true);
    assert_eq!(result["is_error"], false, "{result}");
    assert_eq!(result["output"]["objects"][0]["object_id"], id.as_str());
    assert_eq!(
        result["output"]["objects"][0]["bounds"],
        json!([[11.0, 2.0, 3.0], [15.0, 7.0, 9.0]])
    );
    assert_eq!(r.objects().len(), 1);
    assert_eq!(r.doc.undo_count(), 2);

    // undo (extension, #1038): only the latest record this session published
    let result = r.model(
        "undo1",
        step("u", "Undo move", true, Value::Null, json!({"op":"undo"})),
        true,
    );
    assert_eq!(result["is_error"], false, "{result}");
    assert_eq!(result["output"]["undo_performed"], true);
    let bytes = r
        .doc
        .geometry_archive(Id::parse_uuid(&id).unwrap())
        .unwrap();
    let (bbox, faces, solid) = narwhal_host_document::geometry_facts(&bytes).unwrap();
    assert_eq!(
        &bbox[..3],
        &[1.0, 2.0, 3.0],
        "undo restored the box exactly"
    );
    assert_eq!((faces, solid), (6, true));
    // a second undo is not ours to take any more
    let refused = r.ok("narwhal.model", json!({"request_id":"undo2","batch":step("u", "Undo", true, Value::Null, json!({"op":"undo"}))}));
    assert_eq!(refused["status"], "refused");
    assert_eq!(
        refused["code"],
        "undo_requires_explicit_request_and_latest_ai_record"
    );

    // redo then undo again: one step each, never past ours
    let result = r.model(
        "redo1",
        step("r", "Redo move", true, Value::Null, json!({"op":"redo"})),
        true,
    );
    assert_eq!(result["output"]["redo_performed"], true, "{result}");
    let refused = r.ok("narwhal.model", json!({"request_id":"redo2","batch":step("r", "Redo", true, Value::Null, json!({"op":"redo"}))}));
    assert_eq!(refused["code"], "redo_stack_empty");
    let bytes = r
        .doc
        .geometry_archive(Id::parse_uuid(&id).unwrap())
        .unwrap();
    assert_eq!(
        narwhal_host_document::geometry_facts(&bytes).unwrap().0[0],
        11.0
    );

    // delete by UUID (extension, #1037): the card lists the object
    let staged = r.ok(
        "narwhal.model",
        json!({"request_id":"del1","batch":step("d", "Delete box", false, Value::Null,
        json!({"op":"delete","sources":[id]}))}),
    );
    assert_eq!(staged["status"], "awaiting_local_review", "{staged}");
    let review = r.auto.pending_review().unwrap().clone();
    assert_eq!(review.kind, ReviewKind::Extension);
    assert_eq!(review.summary["objects"][0]["object_id"], id.as_str());
    r.auto.decide(&mut r.doc, &r.facts, true).unwrap();
    let done = r.ok("narwhal.model_result", json!({"request_id":"del1"}));
    assert_eq!(done["result"]["output"]["deleted"], json!([id]), "{done}");
    assert!(r.objects().is_empty());
    assert_eq!(
        r.ok("narwhal.document_summary", json!({}))["object_count"],
        0
    );
    // ...and that delete is one Undo record
    let before = r.doc.undo_count();
    r.doc.undo().unwrap();
    assert_eq!(r.objects().len(), 1);
    assert_eq!(r.doc.undo_count(), before - 1);
}

#[test]
fn refusals_for_unknown_ids_tools_and_commands() {
    if !require_opennurbs() {
        return;
    }
    let mut r = Rig::new(true);
    let unknown = "11111111-2222-4333-8444-555555555555";
    // reads
    assert_eq!(
        r.err("narwhal.object_summary", json!({"object_id":unknown})),
        "object_not_found"
    );
    assert_eq!(
        r.err("narwhal.object_summary", json!({"object_id":"nope"})),
        "invalid_arguments"
    );
    assert_eq!(
        r.err("narwhal.objects", json!({"offset":0,"limit":33})),
        "invalid_arguments"
    );
    assert_eq!(
        r.err("narwhal.objects", json!({"offset":0})),
        "invalid_arguments"
    );
    assert_eq!(
        r.err("narwhal.document_summary", json!({"x":1})),
        "invalid_arguments"
    );
    // delete of an unknown UUID: refused before review, nothing pending
    let v = r.ok(
        "narwhal.model",
        json!({"request_id":"d1","batch":step("d", "Delete", false, Value::Null,
        json!({"op":"delete","sources":[unknown]}))}),
    );
    assert_eq!(
        (v["status"].as_str(), v["code"].as_str()),
        (Some("refused"), Some("object_not_found"))
    );
    assert!(r.auto.pending_review().is_none());
    // duplicates and nil are invalid
    assert_eq!(
        r.err(
            "narwhal.model",
            json!({"request_id":"d2","batch":step("d", "Delete", false, Value::Null,
        json!({"op":"delete","sources":[unknown, unknown]}))})
        ),
        "invalid_arguments"
    );
    // transform of an unknown UUID: Blender-path validator admits the shape; execution
    // fails by name and nothing is recorded
    let result = r.model("t1", step("t", "Move", true, json!(unknown),
        json!({"op":"transform","source":unknown,"translation":[1,0,0],"scale":[1,1,1],"center":[0,0,0],
               "rotation_degrees":0,"axis":[0,0,1]})), true);
    assert_eq!(result["is_error"], true, "{result}");
    assert_eq!(result["output"]["reason"], "object_not_found");
    assert_eq!(r.doc.undo_count(), 0);
    // commands: not allowlisted / unknown
    for name in ["Rotate", "NoSuchCommand", "Mirror"] {
        assert_eq!(
            r.err(
                "narwhal.model",
                json!({"request_id":"c1","batch":step("c", "Cmd", true, Value::Null,
            json!({"op":"command","name":name,"options":{},"points":[],"objects":[]}))})
            ),
            "invalid_arguments",
            "{name}"
        );
    }
    // a modeling op this host cannot build exactly is refused by name before review
    let v = r.ok(
        "narwhal.model",
        json!({"request_id":"s1","batch":step("s", "Sphere", true, Value::Null,
        json!({"op":"sphere","center":[0,0,0],"radius":2}))}),
    );
    assert_eq!(v["code"], "native_solid_kernel_unavailable", "{v}");
    // replay: a used request_id is refused
    r.model(
        "b1",
        step(
            "b",
            "Box",
            true,
            Value::Null,
            json!({"op":"box","origin":[0,0,0],"size":[1,1,1]}),
        ),
        false,
    );
    let v = r.ok(
        "narwhal.model",
        json!({"request_id":"b1","batch":step("b", "Box", true, Value::Null,
        json!({"op":"box","origin":[0,0,0],"size":[1,1,1]}))}),
    );
    assert_eq!(v["status"], "refused", "{v}");
    // declined batch: nothing applied
    assert_eq!(r.doc.object_ids().len(), 0);
    // unknown poll id
    assert_eq!(
        r.err("narwhal.model_result", json!({"request_id":"never"})),
        "object_not_found"
    );
    // save: untitled document refused (no paths cross)
    let v = r.ok("narwhal.save", json!({"request_id":"sv1"}));
    assert_eq!(v["code"], "document_untitled");
}

#[test]
fn metadata_only_session_refuses_modeling_and_unknown_tools_close() {
    if !require_opennurbs() {
        return;
    }
    let mut r = Rig::new(false);
    assert!(!r.auto.tools().iter().any(|t| t == "narwhal.model"));
    let info = r.ok("narwhal.application_info", json!({}));
    assert_eq!(
        info["permissions"],
        json!({"read_only":true,"mutations":false})
    );
    // Neutral runtime field plus its deprecated alias, kept for one release.
    assert_eq!(info["host_runtime_version"], json!(""));
    assert_eq!(info["blender_version"], json!(""));
    let caps = r.ok("narwhal.capabilities", json!({}));
    assert!(caps.is_object());
    // A tool outside the allowlist is not admitted: the service closes without replying.
    r.seq += 1;
    let line =
        json!({"session":S,"seq":r.seq,"tool":"narwhal.model","arguments":{}}).to_string() + "\n";
    r.pipe.0.borrow_mut().incoming.extend(line.as_bytes());
    r.frame();
    assert!(r.service.closed());
    assert!(r.pipe.0.borrow().sent.is_empty());
}

#[test]
fn document_replacement_revokes_the_session() {
    if !require_opennurbs() {
        return;
    }
    let mut r = Rig::new(true);
    r.ok("narwhal.document_summary", json!({}));
    r.facts.document_generation += 1;
    r.seq += 1;
    let line =
        json!({"session":S,"seq":r.seq,"tool":"narwhal.layers","arguments":{"offset":0,"limit":1}})
            .to_string()
            + "\n";
    r.pipe.0.borrow_mut().incoming.extend(line.as_bytes());
    r.frame();
    assert!(r.service.closed());
}

#[test]
fn reads_layers_workspace_selection_with_host_facts() {
    if !require_opennurbs() {
        return;
    }
    let mut r = Rig::new(true);
    let layers = r.ok("narwhal.layers", json!({"offset":0,"limit":32}));
    assert_eq!(layers["total_count"], r.doc.layers().len());
    assert_eq!(layers["layers"][0]["effective_flags"]["available"], true);
    let ws = r.ok("narwhal.workspace", json!({}));
    assert_eq!(ws["cplane"]["available"], false);
    r.facts.cplane = Some(narwhal_host_automation::Frame {
        origin: [0.0; 3],
        xaxis: [1.0, 0.0, 0.0],
        yaxis: [0.0, 1.0, 0.0],
        zaxis: [0.0, 0.0, 1.0],
    });
    r.facts.view = Some(narwhal_host_automation::ViewFact {
        name: "Top".into(),
        projection: "ORTHO",
    });
    let ws = r.ok("narwhal.workspace", json!({}));
    assert_eq!(ws["cplane"]["value"]["zaxis"], json!([0.0, 0.0, 1.0]));
    assert_eq!(
        ws["view"]["value"],
        json!({"name":"Top","projection":"ORTHO"})
    );
    assert_eq!(ws["current_layer_effective"]["available"], true);
    let result = r.model(
        "c",
        step(
            "c",
            "Ring",
            true,
            Value::Null,
            json!({"op":"circle","center":[0,0,0],"radius":5}),
        ),
        true,
    );
    assert_eq!(result["output"]["objects"][0]["closed"], true, "{result}");
    assert_eq!(result["output"]["objects"][0]["type"], "NurbsCurve");
    let id = Id::parse_uuid(
        result["output"]["objects"][0]["object_id"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        r.ok("narwhal.selection_summary", json!({}))["objects"],
        json!([])
    );
    r.doc.select(id, true);
    let sel = r.ok("narwhal.selection_summary", json!({}));
    assert_eq!(sel["objects"][0]["object_id"], id.to_uuid_string());
    assert_eq!(sel["objects"][0]["name"], "Ring");
    // the group table is read now (empty in a new document)
    let groups = r.ok("narwhal.groups", json!({"offset":0,"limit":1}));
    assert_eq!(
        (groups["total_count"].clone(), groups["groups"].clone()),
        (json!(0), json!([])),
        "{groups}"
    );
}

#[test]
fn groups_create_list_and_ungroup_through_local_approval() {
    if !require_opennurbs() {
        return;
    }
    let mut r = Rig::new(true);
    let b1 = new_box(&mut r, "g1", [0.0; 3]);
    let b2 = new_box(&mut r, "g2", [5.0, 0.0, 0.0]);
    let b3 = new_box(&mut r, "g3", [10.0, 0.0, 0.0]);
    let create = |name: &str, ids: &[&str]| {
        step(
            "g",
            "Group",
            true,
            Value::Null,
            json!({"op":"create_group","object_ids":ids,"name":name}),
        )
    };
    // rejected on the card: nothing changes
    let records = r.doc.undo_count();
    let rejected = r.model("gr0", create("Pair", &[&b1, &b2]), false);
    assert!(r.doc.groups().is_empty(), "{rejected}");
    assert_eq!(r.doc.undo_count(), records);
    // approved: one group, both members, one Undo record, the receipt names them
    let result = r.model("gr1", create("Pair", &[&b1, &b2]), true);
    let group = &result["output"]["group"];
    assert_eq!(
        (group["name"].clone(), group["member_count"].clone()),
        (json!("Pair"), json!(2)),
        "{result}"
    );
    assert_eq!(r.doc.undo_count(), records + 1);
    let gid = Id::parse_uuid(group["group_id"].as_str().unwrap()).unwrap();
    let mut members: Vec<String> = r
        .doc
        .group_members(gid)
        .iter()
        .map(Id::to_uuid_string)
        .collect();
    members.sort();
    let mut want = vec![b1.clone(), b2.clone()];
    want.sort();
    assert_eq!(members, want);
    // listed by narwhal.groups (automation_core's discovery)
    let listed = r.ok("narwhal.groups", json!({"offset":0,"limit":8}));
    assert_eq!(listed["total_count"], 1, "{listed}");
    assert_eq!(
        listed["groups"][0]["group_id"],
        gid.to_uuid_string(),
        "{listed}"
    );
    assert_eq!(listed["groups"][0]["name"], "Pair");
    assert_eq!(listed["groups"][0]["member_count"], 2, "{listed}");
    // refusals by automation_core's policy: a case-folded name collision, a locked member
    let clash = r.model("gr2", create("pair", &[&b3]), true);
    assert_eq!(clash["output"]["reason"], "group_name_collision", "{clash}");
    let b3_id = Id::parse_uuid(&b3).unwrap();
    let mut o = r.doc.object(b3_id).unwrap().clone();
    o.attributes.set_locked(true).unwrap();
    let mut tx = r.doc.begin("Lock");
    tx.replace_object(o).unwrap();
    tx.commit();
    let locked = r.model("gr3", create("Solo", &[&b3]), true);
    assert_eq!(
        locked["output"]["reason"], "group_member_unavailable",
        "{locked}"
    );
    assert_eq!(r.doc.groups().len(), 1);
    // ungroup: refused before review for an object in no group or locked
    let ungroup = |ids: &[&str]| {
        step(
            "u",
            "Ungroup",
            false,
            Value::Null,
            json!({"op":"ungroup","sources":ids}),
        )
    };
    let refused = r.ok(
        "narwhal.model",
        json!({"request_id":"ug0","batch":ungroup(&[&b3])}),
    );
    assert_eq!(refused["code"], "object_locked", "{refused}");
    let mut o = r.doc.object(b3_id).unwrap().clone();
    o.attributes.set_locked(false).unwrap();
    let mut tx = r.doc.begin("Unlock");
    tx.replace_object(o).unwrap();
    tx.commit();
    let refused = r.ok(
        "narwhal.model",
        json!({"request_id":"ug1","batch":ungroup(&[&b3])}),
    );
    assert_eq!(refused["code"], "object_not_grouped", "{refused}");
    // the card lists the object and the group it leaves; approval: one Undo record
    let staged = r.ok(
        "narwhal.model",
        json!({"request_id":"ug2","batch":ungroup(&[&b1])}),
    );
    assert_eq!(staged["status"], "awaiting_local_review", "{staged}");
    let review = r.auto.pending_review().unwrap().clone();
    assert_eq!(review.kind, ReviewKind::Extension);
    assert_eq!(review.summary["objects"][0]["object_id"], b1.as_str());
    assert_eq!(
        review.summary["objects"][0]["groups"][0]["name"], "Pair",
        "{}",
        review.summary
    );
    let before = r.doc.undo_count();
    r.auto.decide(&mut r.doc, &r.facts, true).unwrap();
    let done = r.ok("narwhal.model_result", json!({"request_id":"ug2"}));
    assert_eq!(
        done["result"]["output"]["ungrouped"][0]["left_groups"],
        json!([gid.to_uuid_string()]),
        "{done}"
    );
    assert_eq!(r.doc.undo_count(), before + 1);
    assert_eq!(r.doc.group_members(gid), [Id::parse_uuid(&b2).unwrap()]);
    let listed = r.ok("narwhal.groups", json!({"offset":0,"limit":8}));
    assert_eq!(listed["groups"][0]["member_count"], 1, "{listed}");
    r.doc.undo().unwrap();
    assert_eq!(r.doc.group_members(gid).len(), 2);
}

#[test]
fn allowlisted_command_runs_the_command_core_session_in_one_undo_record() {
    if !require_opennurbs() {
        return;
    }
    let mut r = Rig::new(true);
    let result = r.model("cmd1", step("c", "Line", true, Value::Null,
        json!({"op":"command","name":"Line","options":{},"points":[[0,0,0],[3,4,0]],"objects":[]})), true);
    assert_eq!(result["is_error"], false, "{result}");
    let line = result["output"]["objects"][0]["object_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(r.doc.undo_count(), 1);
    let bytes = r
        .doc
        .geometry_archive(Id::parse_uuid(&line).unwrap())
        .unwrap();
    assert_eq!(
        narwhal_host_document::geometry_facts(&bytes).unwrap().0,
        [0.0, 0.0, 0.0, 3.0, 4.0, 0.0]
    );
    // Move the line by UUID through the Move command's own prompts.
    let result = r.model("cmd2", step("c", "Move", true, Value::Null,
        json!({"op":"command","name":"Move","options":{},"points":[[0,0,0],[1,1,0]],"objects":[line]})), true);
    assert_eq!(result["output"]["moved"], 1, "{result}");
    let bytes = r
        .doc
        .geometry_archive(Id::parse_uuid(&line).unwrap())
        .unwrap();
    assert_eq!(
        narwhal_host_document::geometry_facts(&bytes).unwrap().0,
        [1.0, 1.0, 0.0, 4.0, 5.0, 0.0]
    );
    // Box through the command and the host's solid producer.
    let result = r.model("cmd3", step("c", "Box", true, Value::Null,
        json!({"op":"command","name":"Box","options":{},"points":[[0,0,0],[2,3,0],[0,0,4]],"objects":[]})), true);
    assert_eq!(result["is_error"], false, "{result}");
    // Missing input aborts by name instead of waiting; nothing recorded.
    let undo = r.doc.undo_count();
    let result = r.model(
        "cmd4",
        step(
            "c",
            "Line",
            true,
            Value::Null,
            json!({"op":"command","name":"Line","options":{},"points":[[0,0,0]],"objects":[]}),
        ),
        true,
    );
    assert_eq!(result["is_error"], true, "{result}");
    assert_eq!(r.doc.undo_count(), undo);
}

#[test]
fn typed_command_options_reach_the_session() {
    if !require_opennurbs() {
        return;
    }
    let mut r = Rig::new(true);
    // Line BothSides=Yes: the start point is the middle (MEASURED: command_core Line).
    let result = r.model("opt1", step("c", "Line", true, Value::Null,
        json!({"op":"command","name":"Line","options":{"BothSides":true},"points":[[0,0,0],[3,0,0]],"objects":[]})), true);
    assert_eq!(result["is_error"], false, "{result}");
    let id = result["output"]["objects"][0]["object_id"]
        .as_str()
        .unwrap();
    let bytes = r.doc.geometry_archive(Id::parse_uuid(id).unwrap()).unwrap();
    assert_eq!(
        narwhal_host_document::geometry_facts(&bytes).unwrap().0,
        [-3.0, 0.0, 0.0, 3.0, 0.0, 0.0]
    );
}

fn new_box(r: &mut Rig, rid: &str, origin: [f64; 3]) -> String {
    let result = r.model(
        rid,
        step(
            "b",
            "Box",
            true,
            Value::Null,
            json!({"op":"box","origin":origin,"size":[2,3,4]}),
        ),
        true,
    );
    result["output"]["objects"][0]["object_id"]
        .as_str()
        .unwrap()
        .to_string()
}

#[test]
fn published_objects_carry_the_narwhal_ai_tags() {
    if !require_opennurbs() {
        return;
    }
    let mut r = Rig::new(true);
    let id = new_box(&mut r, "t1", [0.0; 3]);
    let o = r.doc.object(Id::parse_uuid(&id).unwrap()).unwrap();
    assert_eq!(o.geometry.user_string("NarwhalAI.Component"), Some("Box"));
    let batch = o.geometry.user_string("NarwhalAI.Batch").unwrap();
    assert!(batch.starts_with("1:"), "{batch}");
}

#[test]
fn layer_edits_rename_color_lock_and_current() {
    if !require_opennurbs() {
        return;
    }
    let mut r = Rig::new(true);
    let made = r.model(
        "l1",
        json!({"label":"Layer","steps":[{"id":"l","name":"Layer","publish":true,"replace":null,
        "action":{"op":"create_layer","name":"Parts","parent_id":null,"color":null}}]}),
        true,
    );
    assert_eq!(made["is_error"], false, "{made}");
    let lid = made["output"]["layer"]["layer_id"]
        .as_str()
        .unwrap()
        .to_string();
    let edit = |name: &str, action: Value| json!({"label":name,"steps":[{"id":"e","name":name,"publish":false,"replace":null,"action":action}]});
    let res = r.model("l2", edit("Edit", json!({"op":"update_layer","layer_id":lid,"name":"Bolts","color":[255,0,0],"locked":true})), true);
    assert_eq!(res["is_error"], false, "{res}");
    let layers = r.ok("narwhal.layers", json!({"offset":0,"limit":32}));
    let row = layers["layers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["layer_id"] == lid.as_str())
        .unwrap()
        .clone();
    assert_eq!(
        (row["name"].as_str(), row["locked_local"].as_bool()),
        (Some("Bolts"), Some(true))
    );
    assert_eq!(
        r.doc.layer(Id::parse_uuid(&lid).unwrap()).unwrap().color,
        [255, 0, 0, 255]
    );
    // one Undo record; undo restores the name
    r.doc.undo().unwrap();
    assert_eq!(
        r.doc.layer(Id::parse_uuid(&lid).unwrap()).unwrap().name,
        "Parts"
    );
    // the current layer cannot be hidden
    let cur = r.doc.layers()[0].id.to_uuid_string();
    let v = r.ok("narwhal.model", json!({"request_id":"l3","batch":edit("Hide", json!({"op":"update_layer","layer_id":cur,"visible":false}))}));
    assert_eq!(v["code"], "current_layer_cannot_be_hidden_or_locked", "{v}");
    let v = r.ok("narwhal.model", json!({"request_id":"l4","batch":edit("X", json!({"op":"update_layer","layer_id":"11111111-2222-4333-8444-555555555555","name":"Q"}))}));
    assert_eq!(v["code"], "layer_not_found");
    // make_current is a host action (not document history)
    r.model(
        "l5",
        edit(
            "Current",
            json!({"op":"update_layer","layer_id":lid,"make_current":true}),
        ),
        true,
    );
    assert_eq!(
        r.auto.take_actions(),
        vec![narwhal_host_automation::HostAction::SetCurrentLayer(
            Id::parse_uuid(&lid).unwrap()
        )]
    );
}

#[test]
fn mirror_and_array_make_exact_closed_copies() {
    if !require_opennurbs() {
        return;
    }
    let mut r = Rig::new(true);
    let id = new_box(&mut r, "b1", [1.0, 0.0, 0.0]);
    let res = r.model(
        "m1",
        step(
            "m",
            "Mirror",
            true,
            Value::Null,
            json!({"op":"mirror","source":id,"origin":[0,0,0],"normal":[1,0,0]}),
        ),
        true,
    );
    assert_eq!(res["is_error"], false, "{res}");
    let o = &res["output"]["objects"][0];
    assert_eq!(o["bounds"], json!([[-3.0, 0.0, 0.0], [-1.0, 3.0, 4.0]]));
    // Outward faces: the mirrored box's signed volume equals the original's (+24).
    let vol = |r: &Rig, id: &str| {
        let bytes = r.doc.geometry_archive(Id::parse_uuid(id).unwrap()).unwrap();
        narwhal_host_document::brep_signed_volume(&bytes).unwrap()
    };
    let original = vol(&r, &id);
    let mirrored = vol(&r, o["object_id"].as_str().unwrap());
    assert!((original - 24.0).abs() < 1e-9, "{original}");
    assert!(
        (mirrored - original).abs() < 1e-9,
        "mirrored {mirrored} vs {original}"
    );
    assert_eq!(
        (o["brep_faces"].as_u64(), o["solid"].as_bool()),
        (Some(6), Some(true))
    );
    // a plane off the origin: x = 10
    let res = r.model(
        "m3",
        step(
            "m",
            "Mirror far",
            true,
            Value::Null,
            json!({"op":"mirror","source":id,"origin":[10,0,0],"normal":[1,0,0]}),
        ),
        true,
    );
    assert_eq!(
        res["output"]["objects"][0]["bounds"],
        json!([[17.0, 0.0, 0.0], [19.0, 3.0, 4.0]]),
        "{res}"
    );
    let undo = r.doc.undo_count();
    let res = r.model(
        "a1",
        step(
            "a",
            "Row",
            true,
            Value::Null,
            json!({"op":"array","source":id,"kind":"linear","count":3,"offset":[5,0,0]}),
        ),
        true,
    );
    let objs = res["output"]["objects"].as_array().unwrap();
    // The advertised contract: `count` NEW copies at k = 1..=count (the source stays).
    assert_eq!(objs.len(), 3, "{res}");
    assert_eq!(objs[1]["bounds"][0], json!([11.0, 0.0, 0.0]));
    assert_eq!(
        r.doc.undo_count(),
        undo + 1,
        "one Undo record for the whole array"
    );
    let res = r.model("a2", step("a", "Ring", true, Value::Null,
        json!({"op":"array","source":id,"kind":"polar","count":2,"axis_origin":[0,0,0],"axis_direction":[0,0,1],"angle_degrees":180})), true);
    // 180 degrees in total over 2 copies: 90 and 180; the second is the half turn.
    let b = &res["output"]["objects"][1]["bounds"];
    assert!(
        (b[0][0].as_f64().unwrap() + 3.0).abs() < 1e-9 && (b[1][1].as_f64().unwrap()).abs() < 1e-9,
        "{b}"
    );
    assert_eq!(
        r.err(
            "narwhal.model",
            json!({"request_id":"a3","batch":step("a", "Bad", true, Value::Null,
        json!({"op":"array","source":id,"kind":"linear","count":65,"offset":[1,0,0]}))})
        ),
        "invalid_arguments"
    );
    assert_eq!(
        r.err(
            "narwhal.model",
            json!({"request_id":"m2","batch":step("m", "Bad", true, Value::Null,
        json!({"op":"mirror","source":id,"origin":[0,0,0],"normal":[0,0,0]}))})
        ),
        "invalid_arguments"
    );
    // curve edits are refused by name, not approximated
    let v = r.ok(
        "narwhal.model",
        json!({"request_id":"o1","batch":step("o", "Offset", true, Value::Null,
        json!({"op":"offset_curve","source":id,"distance":1}))}),
    );
    assert_eq!(v["code"], "native_curve_edit_unavailable");
}

#[test]
fn view_actions_and_ui_state_go_through_the_host_queue() {
    if !require_opennurbs() {
        return;
    }
    let mut r = Rig::new(true);
    r.facts.named_views = vec!["Front detail".into()];
    r.facts.display_modes = vec!["Wireframe".into(), "Shaded".into()];
    r.facts.panels = vec![narwhal_host_automation::Panel {
        id: "layers".into(),
        open: false,
        tabs: vec!["Layers".into()],
        active_tab: None,
    }];
    r.facts.prompt = Some("Start of line".into());
    r.facts.history = (0..20).map(|i| format!("cmd{i}")).collect();
    let undo = r.doc.undo_count();
    assert_eq!(
        r.ok("narwhal.view", json!({"standard_view":"top"}))["status"],
        "queued"
    );
    assert_eq!(
        r.ok("narwhal.view", json!({"display_mode":"shaded"}))["value"],
        "Shaded"
    );
    assert_eq!(
        r.err("narwhal.view", json!({"named_view":"Nope"})),
        "object_not_found"
    );
    assert_eq!(
        r.err("narwhal.view", json!({"standard_view":"diagonal"})),
        "invalid_arguments"
    );
    assert_eq!(
        r.err(
            "narwhal.view",
            json!({"standard_view":"top","projection":"parallel"})
        ),
        "invalid_arguments"
    );
    assert_eq!(
        r.err("narwhal.show_panel", json!({"panel":"nope"})),
        "object_not_found"
    );
    r.ok("narwhal.show_panel", json!({"panel":"layers"}));
    use narwhal_host_automation::HostAction as A;
    assert_eq!(
        r.auto.take_actions(),
        vec![
            A::StandardView("top".into()),
            A::DisplayMode("Shaded".into()),
            A::ShowPanel("layers".into())
        ]
    );
    assert_eq!(r.doc.undo_count(), undo, "view actions never touch Undo");
    let ui = r.ok("narwhal.ui_state", json!({}));
    assert_eq!(ui["command_prompt"], "Start of line");
    assert_eq!(ui["history"].as_array().unwrap().len(), 16);
    assert_eq!(ui["history"][15], "cmd19");
    assert_eq!(ui["panels"][0]["id"], "layers");
    // metadata-only sessions read UI state but cannot act
    let m = Rig::new(false);
    assert!(m.auto.tools().iter().any(|t| t == "narwhal.ui_state"));
    assert!(!m.auto.tools().iter().any(|t| t == "narwhal.view"));
}

#[test]
fn object_attributes_read_reports_each_uuid_and_bounds_its_input() {
    if !require_opennurbs() {
        return;
    }
    let mut r = Rig::new(true);
    let a = new_box(&mut r, "oa1", [0.0; 3]);
    let b = new_box(&mut r, "oa2", [5.0, 0.0, 0.0]);
    let oid = Id::parse_uuid(&a).unwrap();
    let mut tx = r.doc.begin("Edit");
    tx.set_object_user_text(oid, "part", Some("A-1")).unwrap();
    tx.set_object_name(oid, "First").unwrap();
    tx.commit();
    let missing = "00000000-0000-4000-8000-000000000099";
    let read = r.ok(
        "narwhal.object_attributes",
        json!({"object_ids":[a, missing, b]}),
    );
    let rows = read["objects"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0]["name"], "First");
    assert_eq!(rows[0]["user_text"]["part"], "A-1");
    assert_eq!(rows[0]["layer_id"], r.doc.layers()[0].id.to_uuid_string());
    assert_eq!(rows[0]["color"].as_array().unwrap().len(), 4);
    assert_eq!(rows[1], json!({"object_id":missing,"found":false}));
    assert_eq!(rows[2]["found"], true);
    assert!(rows[2]["user_text"].get("part").is_none());
    assert_eq!(read["truncated"], false);
    for bad in [
        json!({}),
        json!({"object_ids":[]}),
        json!({"object_ids":[a, a]}),
        json!({"object_ids":["nope"]}),
        json!({"object_ids":[a], "extra":1}),
        json!({"object_ids":(0..33).map(|i| format!("00000000-0000-4000-8000-{i:012}")).collect::<Vec<_>>()}),
    ] {
        assert_eq!(r.err("narwhal.object_attributes", bad), "invalid_arguments");
    }
    // a large user text is cut at the byte budget and says so
    let mut tx = r.doc.begin("Fill");
    for i in 0..40 {
        tx.set_object_user_text(oid, &format!("k{i:02}"), Some(&"x".repeat(1024)))
            .unwrap();
    }
    tx.commit();
    let big = r.ok("narwhal.object_attributes", json!({"object_ids":[a]}));
    assert_eq!(big["truncated"], true);
    assert_eq!(big["objects"][0]["user_text_truncated"], true);
}

/// #1261: the arguments are bounded, and a host without a bevel kernel refuses the action.
#[test]
fn sub_objects_read_bounds_its_input_and_bevel_needs_a_kernel() {
    if !require_opennurbs() {
        return;
    }
    let mut r = Rig::new(true);
    let id = new_box(&mut r, "so1", [0.0; 3]);
    let good = json!({"object_id":id,"kind":"edges","offset":0,"limit":32});
    let read = r.ok("narwhal.sub_objects", good.clone());
    assert_eq!(read["object_id"], json!(id));
    if read["available"] == true {
        assert_eq!(read["total_count"], 12);
    } else {
        assert_eq!(read["code"], "exact_geometry_required"); // no geometry_core linked
    }
    for (key, value) in [
        ("object_id", json!("nope")),
        ("kind", json!("loops")),
        ("offset", json!(10_001)),
        ("limit", json!(0)),
        ("limit", json!(33)),
        ("extra", json!(1)),
    ] {
        let mut bad = good.clone();
        bad[key] = value;
        assert_eq!(r.err("narwhal.sub_objects", bad), "invalid_arguments");
    }
    let mut unknown = good;
    unknown["object_id"] = json!("00000000-0000-4000-8000-000000000099");
    assert_eq!(r.err("narwhal.sub_objects", unknown), "object_not_found");
    let state = r.doc.edit_state();
    let bevel = json!({"op":"bevel","source":id,"size":0.1,"chamfer":false});
    let refused = r.ok(
        "narwhal.model",
        json!({"request_id":"so2","batch":step("f", "F", true, json!(id), bevel)}),
    );
    assert_eq!(refused["code"], "native_kernel_operation_unavailable");
    assert_eq!(r.doc.edit_state(), state);
}

#[test]
fn attributes_batch_sets_and_removes_user_text_in_one_undo_step() {
    if !require_opennurbs() {
        return;
    }
    let mut r = Rig::new(true);
    let id = new_box(&mut r, "ut1", [0.0; 3]);
    let attrs = |source: &str, user_text: Value| {
        step(
            "a",
            "Text",
            true,
            json!(source),
            json!({"op":"attributes","source":source,"user_text":user_text}),
        )
    };
    let lookup = |r: &Rig, id: &str, key: &str| -> Option<String> {
        r.doc
            .object(Id::parse_uuid(id).unwrap())?
            .attributes
            .user_strings
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
    };
    let published = |done: &Value| {
        done["output"]["objects"][0]["object_id"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let before = r.doc.undo_count();
    let done = r.model("ut2", attrs(&id, json!({"sku":"A-1","note":"first"})), true);
    assert_eq!(done["is_error"], false, "{done}");
    assert_eq!(r.doc.undo_count(), before + 1, "one Undo record");
    let id = published(&done);
    assert_eq!(lookup(&r, &id, "sku").as_deref(), Some("A-1"));
    assert_eq!(lookup(&r, &id, "note").as_deref(), Some("first"));
    assert_eq!(
        lookup(&r, &id, "Part").as_deref(),
        Some("box"),
        "untouched keys stay"
    );
    assert_eq!(
        done["output"]["objects"][0]["attributes"]["user_text"]["sku"],
        "A-1"
    );

    let done = r.model("ut3", attrs(&id, json!({"note":null,"sku":"A-2"})), true);
    let id = published(&done);
    assert_eq!(lookup(&r, &id, "note"), None, "null removes the key");
    assert_eq!(lookup(&r, &id, "sku").as_deref(), Some("A-2"));

    for (rid, edits) in [
        ("ut4", json!({"k":"v".repeat(1025)})),
        ("ut5", json!({"":"v"})),
        ("ut7", json!({"k".repeat(65):"v"})),
    ] {
        let n = r.doc.undo_count();
        let refused = r.ok(
            "narwhal.model",
            json!({"request_id":rid,"batch":attrs(&id, edits)}),
        );
        assert_eq!(refused["status"], "refused", "{refused}");
        assert_eq!(r.doc.undo_count(), n, "a refusal records nothing");
    }
    let unapproved = r.model("ut6", attrs(&id, json!({"sku":"never"})), false);
    assert_ne!(unapproved["is_error"], false, "{unapproved}");
    assert_eq!(lookup(&r, &id, "sku").as_deref(), Some("A-2"));
}

/// #1598: `transform` takes an earlier step's unpublished intermediate, as the schema
/// advertises, and moves it exactly -- no whole-batch rollback.
#[test]
fn transform_takes_an_earlier_step_intermediate() {
    if !require_opennurbs() {
        return;
    }
    let mut r = Rig::new(true);
    let s = |id: &str, publish: bool, action: Value| json!({"id":id,"name":id,"publish":publish,"replace":Value::Null,"action":action});
    let batch = json!({"label":"Wheel","steps":[
        s("blank", false, json!({"op":"box","origin":[0,0,0],"size":[2,3,4]})),
        s("moved", true, json!({"op":"transform","source":"blank","translation":[10,0,0],
            "scale":[1,1,1],"center":[0,0,0],"rotation_degrees":90,"axis":[1,0,0]})),
    ]});
    let before = r.doc.undo_count();
    let done = r.model("inter1", batch, true);
    assert_eq!(done["is_error"], false, "{done}");
    assert_eq!(r.doc.undo_count(), before + 1, "one Undo record");
    let objects = done["output"]["objects"].as_array().unwrap();
    assert_eq!(objects.len(), 1, "{done}");
    // Rotated 90 degrees about X, then moved +10 in X: y in [-4,0], z in [0,3].
    let b = objects[0]["bounds"].as_array().unwrap();
    let near = |v: &Value, w: [f64; 3]| {
        let v = v.as_array().unwrap();
        (0..3).all(|i| (v[i].as_f64().unwrap() - w[i]).abs() < 1e-9)
    };
    assert!(
        near(&b[0], [10.0, -4.0, 0.0]) && near(&b[1], [12.0, 0.0, 3.0]),
        "{b:?}"
    );
    assert_eq!(r.objects().len(), 1, "the unpublished blank stays local");
    // attributes is an in-place edit of a document object: an earlier step is refused
    // at staging (before any approval), and the schema says UUID only.
    let refused = r.ok(
        "narwhal.model",
        json!({"request_id":"inter2","batch":{"label":"T","steps":[
            s("blank", false, json!({"op":"box","origin":[0,0,0],"size":[2,3,4]})),
            s("tagged", true, json!({"op":"attributes","source":"blank","name":"Tagged"})),
        ]}}),
    );
    assert_eq!(refused["status"], "refused", "{refused}");
    assert_eq!(
        refused["code"], "attributes_require_existing_replacement",
        "{refused}"
    );
    fn variant<'a>(v: &'a Value, op: &str) -> Option<&'a Value> {
        if v["properties"]["op"]["const"] == op {
            return Some(v);
        }
        match v {
            Value::Object(m) => m.values().find_map(|c| variant(c, op)),
            Value::Array(a) => a.iter().find_map(|c| variant(c, op)),
            _ => None,
        }
    }
    let schema = narwhal_automation::modeling::schema();
    let says = |op: &str| {
        variant(&schema, op).unwrap()["properties"]["source"]["description"]
            .as_str()
            .unwrap()
            .to_string()
    };
    assert!(says("transform").contains("Earlier step"));
    assert!(
        !says("attributes").contains("Earlier step"),
        "{}",
        says("attributes")
    );
}

fn kinds(v: &Value) -> Vec<String> {
    let events = v["events"].as_array().unwrap();
    events
        .iter()
        .map(|e| e["kind"].as_str().unwrap().to_string())
        .collect()
}

/// #1262: what happened after a revision, each event with a revision of its own.
#[test]
fn the_change_feed_reports_objects_layers_selection_and_commands() {
    if !require_opennurbs() {
        return;
    }
    let mut r = Rig::new(true);
    let since = |r: &mut Rig, rev: &Value| r.ok("narwhal.events_since", json!({"revision":rev}));
    let none = since(&mut r, &json!(0));
    assert_eq!(
        (&none["events"], &none["revision"]),
        (&json!([]), &json!(0))
    );
    let id = new_box(&mut r, "e1", [0.0; 3]);
    let made = since(&mut r, &json!(0));
    let session = made["session"].clone();
    assert_eq!(session.as_str().map(str::len), Some(36), "{made}");
    assert_eq!(
        made,
        json!({"status":"ok","revision":1,"more":false,"session":session,
            "events":[{"kind":"added","object_id":id,"revision":1}]})
    );
    // The same session goes on; one of another run is told to resync.
    let args = json!({"revision":1,"session":session});
    assert_eq!(r.ok("narwhal.events_since", args)["status"], "ok");
    let other = json!({"revision":1,"session":"00000000-0000-0000-0000-000000000000"});
    assert_eq!(
        r.ok("narwhal.events_since", other)["status"],
        "resync_required"
    );
    assert_eq!(since(&mut r, &json!(1))["events"], json!([]));
    // A changed name; Undo of that and of the box; Redo of the box.
    let oid = Id::parse_uuid(&id).unwrap();
    let mut tx = r.doc.begin("Name");
    let mut o = tx.document().object(oid).unwrap().clone();
    o.attributes.name = "Part".into();
    tx.replace_object(o).unwrap();
    tx.commit();
    r.frame();
    r.doc.undo().unwrap();
    r.frame();
    r.doc.undo().unwrap();
    r.frame();
    r.doc.redo().unwrap();
    let v = since(&mut r, &json!(1));
    assert_eq!(kinds(&v), ["changed", "changed", "deleted", "added"]);
    assert!(
        v["events"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["object_id"] == json!(id))
    );
    assert_eq!(
        (&v["events"][0]["revision"], &v["revision"]),
        (&json!(2), &json!(5))
    );
    // Layers: new, changed, gone.
    let mut tx = r.doc.begin("Layer");
    let shown = tx.document().layers()[0].clone();
    let layer = tx.add_layer_path("Walls", &shown).unwrap();
    tx.commit();
    r.frame();
    let mut tx = r.doc.begin("Layer");
    let l = tx.document().layer(layer).unwrap().clone();
    tx.set_layer(narwhal_host_document::Layer { locked: true, ..l })
        .unwrap();
    tx.commit();
    r.frame();
    let mut tx = r.doc.begin("Layer");
    tx.delete_layer(layer).unwrap();
    tx.commit();
    let v = since(&mut r, &json!(5));
    assert_eq!(kinds(&v), ["layer_added", "layer_changed", "layer_deleted"]);
    assert_eq!(v["events"][2]["layer_id"], json!(layer.to_uuid_string()));
    // The document's selection, then the host's own.
    r.doc.select(oid, true);
    r.frame();
    r.facts.selection = Some(Vec::new());
    let v = since(&mut r, &json!(8));
    assert_eq!(kinds(&v), ["selection_changed", "selection_changed"]);
    assert_eq!(
        (&v["events"][0]["selected"], &v["events"][1]["selected"]),
        (&json!(1), &json!(0))
    );
    // One command after another in the next frame, then none.
    r.facts.active_command = Some("Line".into());
    r.frame();
    r.facts.active_command = Some("Box".into());
    r.frame();
    r.facts.active_command = None;
    let v = since(&mut r, &json!(10));
    assert_eq!(
        kinds(&v),
        [
            "command_started",
            "command_ended",
            "command_started",
            "command_ended"
        ]
    );
    let names: Vec<&Value> = v["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| &e["command"])
        .collect();
    assert_eq!(names, ["Line", "Line", "Box", "Box"]);
    assert_eq!(since(&mut r, &json!(15))["status"], "resync_required");
    // A later call of the same frame sees what the one before it did.
    r.doc.undo().unwrap();
    let args = br#"{"revision":14}"#;
    let out = r
        .auto
        .execute(&mut r.doc, &r.facts, "narwhal.events_since", args);
    let Outcome::Result(text) = out else {
        panic!("no result")
    };
    let v: Value = serde_json::from_slice(&text).unwrap();
    assert_eq!(kinds(&v), ["layer_added"]);
    for bad in [
        json!({}),
        json!({"revision":-1}),
        json!({"revision":0,"x":1}),
        json!({"revision":0,"session":7}),
        json!({"revision":0,"session":"short"}),
    ] {
        assert_eq!(r.err("narwhal.events_since", bad), "invalid_arguments");
    }
    r.facts.ui_ready = false;
    assert_eq!(
        r.err("narwhal.events_since", json!({"revision":0})),
        "application_unavailable"
    );
}

/// #1262: more events than the buffer holds: the reader is told to read again.
#[test]
fn the_change_feed_asks_for_a_resync_after_too_many_events() {
    if !require_opennurbs() {
        return;
    }
    use narwhal_host_automation::MAX_EVENTS;
    let mut r = Rig::new(false);
    for i in 0..=MAX_EVENTS {
        r.facts.selection = Some(vec![Id::NIL; i % 2]);
        r.frame();
    }
    // Frame 0 selects nothing, as before; every later one changes the selection.
    let all = r.ok("narwhal.events_since", json!({"revision":0}));
    assert_eq!((&all["status"], &all["more"]), (&json!("ok"), &json!(true)));
    r.facts.active_command = Some("Line".into());
    let late = r.ok("narwhal.events_since", json!({"revision":0}));
    assert_eq!(
        late,
        json!({"status":"resync_required","revision":MAX_EVENTS + 1,"oldest_revision":1,
            "session":all["session"]})
    );
    let rest = r.ok("narwhal.events_since", json!({"revision":MAX_EVENTS}));
    assert_eq!(kinds(&rest), ["command_started"]);
}

/// #1262: a wait is answered by a later frame, and the frames before it are not held up.
#[test]
fn the_change_feed_wait_ends_early_on_a_change() {
    if !require_opennurbs() {
        return;
    }
    let mut r = Rig::new(false);
    let line = json!({"session":S,"seq":1,"tool":"narwhal.events_wait",
        "arguments":{"revision":0,"timeout_ms":4000}});
    let line = line.to_string() + "\n";
    r.pipe.0.borrow_mut().incoming.extend(line.as_bytes());
    let start = Instant::now();
    for _ in 0..50 {
        r.frame();
    }
    assert!(r.pipe.0.borrow().sent.is_empty());
    r.facts.active_command = Some("Line".into());
    r.frame();
    assert!(start.elapsed().as_millis() < 4000);
    let reply: Value = serde_json::from_slice(&r.pipe.0.borrow().sent).unwrap();
    assert_eq!(kinds(&reply["result"]), ["command_started"]);
}

#[test]
fn history_read_lists_labelled_steps_and_the_current_position() {
    if !require_opennurbs() {
        return;
    }
    let mut r = Rig::new(true);
    let empty = r.ok("narwhal.history", json!({}));
    assert_eq!(empty["undo"], json!([]));
    assert_eq!(empty["current_step_id"], Value::Null);
    for (i, origin) in [[0.0; 3], [5.0, 0.0, 0.0], [10.0, 0.0, 0.0]]
        .iter()
        .enumerate()
    {
        new_box(&mut r, &format!("h{i}"), *origin);
    }
    let h = r.ok("narwhal.history", json!({}));
    let undo = h["undo"].as_array().unwrap();
    assert_eq!(undo.len(), 3);
    assert_eq!(h["undo_total"], 3);
    let ids: Vec<u64> = undo
        .iter()
        .map(|s| s["step_id"].as_u64().unwrap())
        .collect();
    assert!(ids.windows(2).all(|w| w[0] < w[1]), "oldest first: {ids:?}");
    assert!(
        undo.iter()
            .all(|s| !s["label"].as_str().unwrap().is_empty())
    );
    assert_eq!(h["current_step_id"], json!(ids[2]));
    assert_eq!(h["redo"], json!([]));
    r.doc.undo().unwrap();
    r.doc.undo().unwrap();
    let h = r.ok("narwhal.history", json!({}));
    assert_eq!(h["undo"].as_array().unwrap().len(), 1);
    assert_eq!(h["current_step_id"], json!(ids[0]));
    assert_eq!(h["redo_total"], 2);
    assert_eq!(h["redo"][0]["step_id"], json!(ids[1]), "nearest Redo first");
    assert_eq!(h["redo"][1]["step_id"], json!(ids[2]));
    // a new edit after Undo drops the Redo record and its ID is never reused
    new_box(&mut r, "h3", [15.0, 0.0, 0.0]);
    let h = r.ok("narwhal.history", json!({}));
    assert_eq!(h["redo"], json!([]));
    let last = h["current_step_id"].as_u64().unwrap();
    assert!(!ids.contains(&last));
    for bad in [json!({"x":1}), json!({"limit":1})] {
        assert_eq!(r.err("narwhal.history", bad), "invalid_arguments");
    }
}

#[test]
fn document_settings_reads_edits_scales_rolls_back_and_undoes_atomically() {
    if !require_opennurbs() {
        return;
    }
    let mut r = Rig::new(true);

    // 1. Read initial units & all three tolerances via document_summary and workspace.
    let summary = r.ok("narwhal.document_summary", json!({}));
    let ws = r.ok("narwhal.workspace", json!({}));
    assert_eq!(summary["unit_system"], ws["unit_system"]);
    assert_eq!(summary["tolerance"], ws["tolerance"]);
    assert_eq!(
        summary["angle_tolerance_degrees"],
        ws["angle_tolerance_degrees"]
    );
    assert_eq!(summary["relative_tolerance"], ws["relative_tolerance"]);
    assert!(summary["angle_tolerance_degrees"].as_f64().unwrap() > 0.0);
    assert!(summary["relative_tolerance"].as_f64().unwrap() > 0.0);

    let ds_step = |unit_system: Value,
                   scale_geometry: Value,
                   abs_tol: Value,
                   angle_deg: Value,
                   rel_tol: Value| {
        step(
            "ds",
            "Document settings",
            true,
            Value::Null,
            json!({
                "op": "document_settings",
                "unit_system": unit_system,
                "scale_geometry": scale_geometry,
                "absolute_tolerance": abs_tol,
                "angle_tolerance_degrees": angle_deg,
                "relative_tolerance": rel_tol,
            }),
        )
    };

    // If a fresh document starts in "None", scaling is refused before review while
    // tolerance-only and unscaled unit assignment succeed.
    if summary["unit_system"] == "None" {
        let undo_before = r.doc.undo_count();
        let refused = r.ok(
            "narwhal.model",
            json!({"request_id":"ds-none-scale","batch":ds_step(json!("Millimeters"), json!(true), Value::Null, Value::Null, Value::Null)}),
        );
        assert_eq!(refused["status"], "refused", "{refused}");
        assert_eq!(
            refused["code"], "current_unit_scale_unavailable_for_scaling",
            "{refused}"
        );
        assert_eq!(r.doc.undo_count(), undo_before);
    }

    // Set baseline Millimeters + known tolerances (unscaled).
    let init = r.model(
        "ds-init",
        ds_step(
            json!("Millimeters"),
            json!(false),
            json!(0.01),
            json!(1.0),
            json!(0.01),
        ),
        true,
    );
    assert_eq!(init["is_error"], false, "{init}");

    // Create a 10x10x10 box at [0,0,0].
    let box1_res = r.model(
        "ds-box1",
        step(
            "b1",
            "Box1",
            true,
            Value::Null,
            json!({"op":"box","origin":[0,0,0],"size":[10,10,10]}),
        ),
        true,
    );
    let box1_id = Id::parse_uuid(
        box1_res["output"]["objects"][0]["object_id"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    let box_bounds = |r: &Rig, id: Id| {
        let bytes = r.doc.geometry_archive(id).unwrap();
        narwhal_host_document::geometry_facts(&bytes).unwrap().0
    };
    assert_eq!(box_bounds(&r, box1_id), [0.0, 0.0, 0.0, 10.0, 10.0, 10.0]);

    // 2. Refused / invalid inputs produce named refusal codes with zero doc/undo change.
    let undo_before = r.doc.undo_count();
    let rev_before = r.doc.revision();
    for (rid, batch, expected_code) in [
        (
            "bad-unit",
            ds_step(
                json!("Furlongs"),
                json!(true),
                Value::Null,
                Value::Null,
                Value::Null,
            ),
            "unknown_unit_system",
        ),
        (
            "bad-none",
            ds_step(
                json!("None"),
                json!(false),
                Value::Null,
                Value::Null,
                Value::Null,
            ),
            "non_unit_placeholder",
        ),
        (
            "bad-custom",
            ds_step(
                json!("CustomUnits"),
                json!(false),
                Value::Null,
                Value::Null,
                Value::Null,
            ),
            "custom_units_unsupported",
        ),
        (
            "bad-missing-scale",
            ds_step(
                json!("Inches"),
                Value::Null,
                Value::Null,
                Value::Null,
                Value::Null,
            ),
            "scale_geometry_required_on_unit_change",
        ),
        (
            "bad-scale-no-unit",
            ds_step(
                Value::Null,
                json!(true),
                json!(0.001),
                Value::Null,
                Value::Null,
            ),
            "scale_geometry_requires_unit_system",
        ),
        (
            "bad-empty",
            ds_step(
                Value::Null,
                Value::Null,
                Value::Null,
                Value::Null,
                Value::Null,
            ),
            "empty_document_settings_update",
        ),
        (
            "bad-abs-zero",
            ds_step(
                Value::Null,
                Value::Null,
                json!(0.0),
                Value::Null,
                Value::Null,
            ),
            "invalid_absolute_tolerance",
        ),
        (
            "bad-abs-neg",
            ds_step(
                Value::Null,
                Value::Null,
                json!(-0.01),
                Value::Null,
                Value::Null,
            ),
            "invalid_absolute_tolerance",
        ),
        (
            "bad-angle",
            ds_step(
                Value::Null,
                Value::Null,
                Value::Null,
                json!(180.0),
                Value::Null,
            ),
            "invalid_angle_tolerance",
        ),
        (
            "bad-rel",
            ds_step(
                Value::Null,
                Value::Null,
                Value::Null,
                Value::Null,
                json!(2.0),
            ),
            "invalid_relative_tolerance",
        ),
    ] {
        let v = r.ok("narwhal.model", json!({"request_id":rid,"batch":batch}));
        assert_eq!(v["status"], "refused", "{rid}: {v}");
        assert_eq!(v["code"], expected_code, "{rid}: {v}");
        assert_eq!(v["applied"], false, "{rid}: {v}");
        assert!(r.auto.pending_review().is_none());
    }
    assert_eq!(r.doc.undo_count(), undo_before);
    assert_eq!(r.doc.revision(), rev_before);

    // 3. Denied approval leaves document and Undo untouched.
    let denied = r.model(
        "ds-deny",
        ds_step(
            json!("Meters"),
            json!(true),
            json!(0.001),
            Value::Null,
            Value::Null,
        ),
        false,
    );
    assert_eq!(denied["output"]["code"], "modeling_rejected");
    assert_eq!(r.doc.undo_count(), undo_before);
    assert_eq!(r.doc.units().0, narwhal_host_document::UNITS_MILLIMETERS);
    assert_eq!(box_bounds(&r, box1_id), [0.0, 0.0, 0.0, 10.0, 10.0, 10.0]);

    // 4. Unscaled unit change keeps geometry numbers unchanged in ONE Undo record.
    let unscaled = r.model(
        "ds-unscaled",
        ds_step(
            json!("Centimeters"),
            json!(false),
            Value::Null,
            Value::Null,
            Value::Null,
        ),
        true,
    );
    assert_eq!(unscaled["is_error"], false, "{unscaled}");
    assert_eq!(
        unscaled["output"]["document_settings"]["geometry_scaled"],
        false
    );
    assert_eq!(unscaled["output"]["document_settings"]["scale_factor"], 1.0);
    assert_eq!(r.doc.undo_count(), undo_before + 1);
    assert_eq!(
        r.doc.units(),
        (narwhal_host_document::UNITS_CENTIMETERS, 0.01)
    );
    assert_eq!(box_bounds(&r, box1_id), [0.0, 0.0, 0.0, 10.0, 10.0, 10.0]);

    // 5. Combined unit + scaling + tolerances in ONE request & ONE Undo record.
    let staged = r.ok(
        "narwhal.model",
        json!({
            "request_id": "ds-scaled",
            "batch": ds_step(json!("Inches"), json!(true), Value::Null, json!(0.5), json!(0.005)),
        }),
    );
    assert_eq!(staged["status"], "awaiting_local_review");
    let review = r.auto.pending_review().unwrap().clone();
    assert_eq!(
        review.summary["document_settings_summary"]["will_scale_geometry"],
        true
    );
    r.auto.decide(&mut r.doc, &r.facts, true).unwrap();
    let scaled_res =
        r.ok("narwhal.model_result", json!({"request_id":"ds-scaled"}))["result"].clone();
    assert_eq!(scaled_res["is_error"], false, "{scaled_res}");
    let ds = &scaled_res["output"]["document_settings"];
    let expected_factor = 10.0 / 25.4;
    assert_eq!(ds["unit_system"], "Inches");
    assert_eq!(ds["geometry_scaled"], true);
    assert!((ds["scale_factor"].as_f64().unwrap() - expected_factor).abs() < 1e-12);
    assert_eq!(ds["scaled_object_count"], 1);
    assert_eq!(r.doc.undo_count(), undo_before + 2);
    assert_eq!(r.doc.units().0, narwhal_host_document::UNITS_INCHES);
    assert!((r.doc.units().1 - 0.01 * expected_factor).abs() < 1e-12);
    assert!((r.doc.angle_tolerance_degrees() - 0.5).abs() < 1e-12);
    assert!((r.doc.relative_tolerance() - 0.005).abs() < 1e-12);

    let scaled_box = box_bounds(&r, box1_id);
    for (got, want) in scaled_box.iter().zip([
        0.0,
        0.0,
        0.0,
        10.0 * expected_factor,
        10.0 * expected_factor,
        10.0 * expected_factor,
    ]) {
        assert!((got - want).abs() < 1e-9, "got={got} want={want}");
    }

    let read_after = r.ok("narwhal.document_summary", json!({}));
    assert_eq!(read_after["unit_system"], "Inches");
    assert!((read_after["tolerance"].as_f64().unwrap() - 0.01 * expected_factor).abs() < 1e-12);
    assert!((read_after["angle_tolerance_degrees"].as_f64().unwrap() - 0.5).abs() < 1e-12);
    assert!((read_after["relative_tolerance"].as_f64().unwrap() - 0.005).abs() < 1e-12);

    // 6. Single Undo restores units, all tolerances, AND geometry; Redo reapplies all.
    let undo_mcp = r.model(
        "ds-undo",
        step(
            "u",
            "Undo settings",
            true,
            Value::Null,
            json!({"op":"undo"}),
        ),
        true,
    );
    assert_eq!(undo_mcp["output"]["undo_performed"], true, "{undo_mcp}");
    assert_eq!(r.doc.undo_count(), undo_before + 1);
    assert_eq!(
        r.doc.units(),
        (narwhal_host_document::UNITS_CENTIMETERS, 0.01)
    );
    assert!((r.doc.angle_tolerance_degrees() - 1.0).abs() < 1e-12);
    assert!((r.doc.relative_tolerance() - 0.01).abs() < 1e-12);
    assert_eq!(box_bounds(&r, box1_id), [0.0, 0.0, 0.0, 10.0, 10.0, 10.0]);

    let redo_mcp = r.model(
        "ds-redo",
        step(
            "r",
            "Redo settings",
            true,
            Value::Null,
            json!({"op":"redo"}),
        ),
        true,
    );
    assert_eq!(redo_mcp["output"]["redo_performed"], true, "{redo_mcp}");
    assert_eq!(r.doc.undo_count(), undo_before + 2);
    assert_eq!(r.doc.units().0, narwhal_host_document::UNITS_INCHES);
    assert!((r.doc.angle_tolerance_degrees() - 0.5).abs() < 1e-12);
    assert!((r.doc.relative_tolerance() - 0.005).abs() < 1e-12);
    for (got, want) in box_bounds(&r, box1_id).iter().zip([
        0.0,
        0.0,
        0.0,
        10.0 * expected_factor,
        10.0 * expected_factor,
        10.0 * expected_factor,
    ]) {
        assert!((got - want).abs() < 1e-9, "got={got} want={want}");
    }

    // 7. Tolerance-only edit + explicit absolute_tolerance with scaling both work in 1 Undo.
    let tol_only = r.model(
        "ds-tol",
        ds_step(
            Value::Null,
            Value::Null,
            json!(0.002),
            json!(0.25),
            json!(0.0025),
        ),
        true,
    );
    assert_eq!(tol_only["is_error"], false, "{tol_only}");
    assert_eq!(r.doc.undo_count(), undo_before + 3);
    assert!((r.doc.units().1 - 0.002).abs() < 1e-12);
    assert!((r.doc.angle_tolerance_degrees() - 0.25).abs() < 1e-12);
    assert!((r.doc.relative_tolerance() - 0.0025).abs() < 1e-12);
    r.doc.undo().unwrap();
    assert!((r.doc.angle_tolerance_degrees() - 0.5).abs() < 1e-12);
    r.doc.redo().unwrap();

    // 8. Mid-operation scaling failure (second object has an un-transformable master)
    // rolls back the first scaled object, units, tolerances, and adds zero Undo records.
    let mut master_obj = r.doc.object(box1_id).unwrap().clone();
    master_obj.id = Id::new_random();
    master_obj.master = Some(narwhal_host_document::Master::new(
        std::sync::Arc::from(b"not-valid-bintools".as_slice()),
        serde_json::Map::new(),
    ));
    let mut tx = r.doc.begin("Add master");
    tx.add_object(master_obj).unwrap();
    assert!(tx.commit());

    let pre_fail_undo = r.doc.undo_count();
    let pre_fail_units = r.doc.units();
    let pre_fail_angle = r.doc.angle_tolerance_degrees();
    let pre_fail_rel = r.doc.relative_tolerance();
    let pre_fail_box = box_bounds(&r, box1_id);
    let failed = r.model(
        "ds-mid-fail",
        ds_step(
            json!("Millimeters"),
            json!(true),
            json!(0.05),
            json!(2.0),
            json!(0.02),
        ),
        true,
    );
    assert_eq!(failed["is_error"], true, "{failed}");
    assert_eq!(
        failed["output"]["reason"], "exact_master_scaling_failed",
        "{failed}"
    );
    assert_eq!(failed["output"]["rollback_confirmed"], true, "{failed}");
    assert_eq!(r.doc.undo_count(), pre_fail_undo);
    assert_eq!(r.doc.units(), pre_fail_units);
    assert_eq!(r.doc.angle_tolerance_degrees(), pre_fail_angle);
    assert_eq!(r.doc.relative_tolerance(), pre_fail_rel);
    assert_eq!(box_bounds(&r, box1_id), pre_fail_box);
}

#[test]
fn undo_to_returns_to_a_history_step_exactly_and_needs_approval() {
    if !require_opennurbs() {
        return;
    }
    let mut r = Rig::new(true);
    let a = new_box(&mut r, "u1", [0.0; 3]);
    let ids = |r: &mut Rig| -> Vec<u64> {
        r.ok("narwhal.history", json!({}))["undo"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["step_id"].as_u64().unwrap())
            .collect()
    };
    let first = ids(&mut r)[0];
    let archive = |r: &Rig, id: &str| r.doc.geometry_archive(Id::parse_uuid(id).unwrap()).unwrap();
    let a_bytes = archive(&r, &a);
    new_box(&mut r, "u2", [5.0, 0.0, 0.0]);
    new_box(&mut r, "u3", [10.0, 0.0, 0.0]);
    let all = ids(&mut r);
    assert_eq!(all.len(), 3);
    let undo_to = |id: u64| {
        step(
            "t",
            "Return",
            true,
            Value::Null,
            json!({"op":"undo_to","step_id":id}),
        )
    };
    let ask = |r: &mut Rig, rid: &str, id: u64| {
        r.ok(
            "narwhal.model",
            json!({"request_id":rid,"batch":undo_to(id)}),
        )
    };

    // not approved: nothing changes
    r.model("t1", undo_to(first), false);
    assert_eq!(r.objects().len(), 3);

    // approved: back to the first step, the first box byte-identical
    let done = r.model("t2", undo_to(first), true);
    assert_eq!(done["is_error"], false, "{done}");
    assert_eq!(done["output"]["records"].as_array().unwrap().len(), 2);
    assert_eq!(r.objects().len(), 1);
    assert_eq!(archive(&r, &a), a_bytes, "exact geometry restored");
    let h = r.ok("narwhal.history", json!({}));
    assert_eq!(h["current_step_id"], json!(first));
    assert_eq!(h["redo_total"], 2);

    // forward again through Redo, by the same IDs
    let done = r.model("t3", undo_to(all[2]), true);
    assert_eq!(done["output"]["direction"], "redo");
    assert_eq!(r.objects().len(), 3);
    assert_eq!(ids(&mut r), all);

    // the current step and a step a new edit removed are refused by name
    let current = ask(&mut r, "t4", all[2]);
    assert_eq!(current["code"], "step_already_current");
    r.model("t5", undo_to(first), true);
    new_box(&mut r, "u4", [20.0, 0.0, 0.0]);
    let stale = ask(&mut r, "t6", all[2]);
    assert_eq!(stale["status"], "refused");
    assert_eq!(stale["code"], "stale_step_id");
    assert_eq!(r.objects().len(), 2);
    for bad in [json!(-1), json!(1.5), json!("1"), Value::Null] {
        let b = step(
            "t",
            "Return",
            true,
            Value::Null,
            json!({"op":"undo_to","step_id":bad}),
        );
        assert_eq!(
            r.err("narwhal.model", json!({"request_id":"t7","batch":b})),
            "invalid_arguments"
        );
    }
}

/// One Undo record made outside any automation session.
fn user_edit(doc: &mut Document, name: &str) {
    let mut layer = doc.layers()[0].clone();
    layer.id = Id::new_random();
    layer.name = name.into();
    let mut tx = doc.begin(name);
    tx.add_layer(layer).unwrap();
    assert!(tx.commit());
}

#[test]
fn undo_to_refuses_to_cross_a_record_this_session_did_not_make() {
    if !require_opennurbs() {
        return;
    }
    let undo_to = |id: u64| {
        step(
            "t",
            "Return",
            true,
            Value::Null,
            json!({"op":"undo_to","step_id":id}),
        )
    };
    let user_layer = |r: &mut Rig, name: &str| {
        user_edit(&mut r.doc, name);
        r.doc.edit_state()
    };
    const FOREIGN: &str = "step_crosses_record_not_made_by_this_session";
    let mut r = Rig::new(true);
    new_box(&mut r, "o1", [0.0; 3]);
    let ours = r.doc.edit_state();
    let user = user_layer(&mut r, "User layer");
    new_box(&mut r, "o2", [5.0, 0.0, 0.0]);
    let last = r.doc.edit_state();

    // back across the user's record: refused before the review card, nothing changes
    let revision = r.doc.revision();
    let refused = r.ok(
        "narwhal.model",
        json!({"request_id":"x1","batch":undo_to(ours)}),
    );
    assert_eq!(refused["status"], "refused", "{refused}");
    assert_eq!(refused["code"], FOREIGN);
    assert!(r.auto.pending_review().is_none());
    assert_eq!((r.doc.revision(), r.doc.edit_state()), (revision, last));

    // back TO the user's record crosses only this session's own
    let done = r.model("x2", undo_to(user), true);
    assert_eq!(done["is_error"], false, "{done}");
    assert_eq!(r.doc.edit_state(), user);
    assert_eq!(r.objects().len(), 1);

    // forward across a user's record: refused as well
    r.doc.undo().unwrap();
    r.doc.undo().unwrap();
    let revision = r.doc.revision();
    let refused = r.ok(
        "narwhal.model",
        json!({"request_id":"x3","batch":undo_to(last)}),
    );
    assert_eq!(refused["code"], FOREIGN);
    assert_eq!(r.doc.revision(), revision);

    // forward to our own step; the plain redo that follows may not take the user's record
    let done = r.model("x4", undo_to(ours), true);
    assert_eq!(done["is_error"], false, "{done}");
    let refused = r.ok(
        "narwhal.model",
        json!({"request_id":"x5","batch":step("r", "Redo", true, Value::Null, json!({"op":"redo"}))}),
    );
    assert_eq!(refused["code"], "redo_requires_latest_ai_undo");

    // another session on the same document owns none of these records
    let mut other = Rig::new(true);
    std::mem::swap(&mut other.doc, &mut r.doc);
    other.doc.redo().unwrap();
    let refused = other.ok(
        "narwhal.model",
        json!({"request_id":"y1","batch":undo_to(ours)}),
    );
    assert_eq!(refused["code"], FOREIGN);
}

/// #1258/#1259: every read this host serves is in the shared catalog, or no agent can call it;
/// the manifest reports the history and attribute reads as served in both scopes.
#[test]
fn served_reads_are_in_the_catalog_and_the_manifest() {
    use narwhal_automation::catalog;
    if !require_opennurbs() {
        return;
    }
    for modeling in [false, true] {
        let mut r = Rig::new(modeling);
        for tool in narwhal_host_automation::READ_TOOLS
            .iter()
            .chain(&narwhal_host_automation::UI_READ_TOOLS)
            .chain(&narwhal_host_automation::ATTRIBUTE_READ_TOOLS)
            .chain(&narwhal_host_automation::SUB_OBJECT_READ_TOOLS)
            .chain(&narwhal_host_automation::HISTORY_READ_TOOLS)
        {
            assert!(
                *tool == "narwhal.capabilities"
                    || catalog::READS.iter().any(|(name, _, _)| name == tool),
                "{tool} is served but not in the catalog"
            );
        }
        let manifest = r.ok("narwhal.capabilities", json!({}));
        for name in [
            "narwhal_history",
            "narwhal_object_attributes",
            "narwhal_sub_objects",
        ] {
            let entry = manifest["entries"]
                .as_array()
                .unwrap()
                .iter()
                .find(|e| e["name"] == name)
                .expect(name);
            assert_eq!(entry["executable"], true, "{name}: {entry}");
        }
    }
}

fn block_step(action: Value) -> Value {
    step("k", "Block", true, Value::Null, action)
}

fn create_block(r: &mut Rig, rid: &str, name: &str, base: [f64; 3], ids: &[&str]) -> Value {
    let done = r.model(
        rid,
        block_step(json!({"op":"create_block","name":name,"object_ids":ids,"base_point":base})),
        true,
    );
    assert_eq!(done["is_error"], false, "{done}");
    done["output"]["block"].clone()
}

fn insert_block(r: &mut Rig, rid: &str, name: &str, point: [f64; 3], scale: [f64; 3]) -> Value {
    let done = r.model(
        rid,
        block_step(json!({"op":"insert_block","definition":name,"point":point,
            "rotation_degrees":0,"axis":[0,0,1],"scale":scale})),
        true,
    );
    assert_eq!(done["is_error"], false, "{done}");
    done["output"]["block"].clone()
}

fn page(r: &mut Rig, tool: &str, key: &str) -> Vec<Value> {
    r.ok(tool, json!({"offset":0,"limit":32}))[key]
        .as_array()
        .unwrap()
        .clone()
}

fn matrix(v: &Value) -> [[f64; 4]; 4] {
    serde_json::from_value(v.clone()).unwrap()
}

/// #1260 acceptance 1: nested blocks read back as a definition tree with instance counts.
#[test]
fn blocks_list_returns_the_definition_tree_and_instance_counts() {
    if !require_opennurbs() {
        return;
    }
    let mut r = Rig::new(true);
    let b1 = new_box(&mut r, "r1", [0.0; 3]);
    let inner = create_block(&mut r, "r2", "Inner", [0.0; 3], &[&b1]);
    let b2 = new_box(&mut r, "r3", [20.0, 0.0, 0.0]);
    let i1 = inner["instance_id"].as_str().unwrap().to_string();
    let undos = r.doc.undo_count();
    let outer = create_block(&mut r, "r4", "Outer", [1.0, 2.0, 3.0], &[&i1, &b2]);
    assert_eq!(r.doc.undo_count(), undos + 1, "one Undo record");
    assert_eq!(outer["member_ids"], json!([i1, b2]));
    insert_block(&mut r, "r5", "Outer", [50.0, 0.0, 0.0], [1.0; 3]);
    insert_block(&mut r, "r6", "Inner", [60.0, 0.0, 0.0], [1.0; 3]);

    let defs = page(&mut r, "narwhal.blocks", "definitions");
    assert_eq!(defs.len(), 2, "{defs:?}");
    let by = |n: &str| defs.iter().find(|d| d["name"] == n).unwrap().clone();
    let (i, o) = (by("Inner"), by("Outer"));
    assert_eq!(i["definition_id"], inner["definition_id"]);
    assert_eq!(i["member_count"], 1);
    assert_eq!(i["member_ids"], json!([b1]));
    assert_eq!(i["base_point"], json!([0.0, 0.0, 0.0]));
    assert_eq!(i["nested"], json!([]));
    assert_eq!(
        (&i["instance_count"], &i["nested_instance_count"]),
        (&json!(1), &json!(1))
    );
    assert_eq!(o["member_count"], 2);
    assert_eq!(
        o["nested"],
        json!([{"definition_id":inner["definition_id"],"name":"Inner","count":1}])
    );
    assert_eq!(
        (&o["instance_count"], &o["nested_instance_count"]),
        (&json!(2), &json!(0))
    );

    let instances = page(&mut r, "narwhal.block_instances", "instances");
    assert_eq!(instances.len(), 4, "{instances:?}");
    let nested = instances
        .iter()
        .find(|x| x["object_id"] == i1.as_str())
        .unwrap();
    assert_eq!(nested["member_of_definition_id"], outer["definition_id"]);
    // The nested instance moved by -base into Outer's coordinates.
    assert_eq!(
        matrix(&nested["transform"]),
        [
            [1., 0., 0., -1.],
            [0., 1., 0., -2.],
            [0., 0., 1., -3.],
            [0., 0., 0., 1.]
        ]
    );
    let placed = instances
        .iter()
        .find(|x| x["object_id"] == outer["instance_id"])
        .unwrap();
    assert_eq!(placed["member_of_definition_id"], Value::Null);
    assert_eq!(placed["definition_name"], "Outer");
    assert_eq!(
        matrix(&placed["transform"]),
        [
            [1., 0., 0., 1.],
            [0., 1., 0., 2.],
            [0., 0., 1., 3.],
            [0., 0., 0., 1.]
        ]
    );
}

/// #1260 acceptance 2: the placement is written exactly and read back to 1e-12, also
/// after a .3dm save and reopen; one Undo takes the instance out again.
#[test]
fn inserting_an_instance_writes_the_exact_transform() {
    if !require_opennurbs() {
        return;
    }
    let mut r = Rig::new(true);
    let b = new_box(&mut r, "r1", [0.0; 3]);
    create_block(&mut r, "r2", "Bolt", [0.0; 3], &[&b]);
    let (point, degrees, axis, scale) = (
        [1.25, -2.5, 7.0],
        33.0_f64,
        [1.0, 1.0, 1.0],
        [2.0, 3.0, 0.5],
    );
    // Independent expectation: the rotation by its unit quaternion.
    let n = 3.0_f64.sqrt();
    let (w, s) = (
        (degrees.to_radians() / 2.0).cos(),
        (degrees.to_radians() / 2.0).sin(),
    );
    let (x, y, z) = (s * axis[0] / n, s * axis[1] / n, s * axis[2] / n);
    let rot = [
        [
            1. - 2. * (y * y + z * z),
            2. * (x * y - w * z),
            2. * (x * z + w * y),
        ],
        [
            2. * (x * y + w * z),
            1. - 2. * (x * x + z * z),
            2. * (y * z - w * x),
        ],
        [
            2. * (x * z - w * y),
            2. * (y * z + w * x),
            1. - 2. * (x * x + y * y),
        ],
    ];
    let check = |m: [[f64; 4]; 4]| {
        for i in 0..3 {
            for j in 0..3 {
                assert!((m[i][j] - rot[i][j] * scale[j]).abs() <= 1e-12, "{m:?}");
            }
            assert!((m[i][3] - point[i]).abs() <= 1e-12, "{m:?}");
        }
        assert_eq!(m[3], [0., 0., 0., 1.]);
    };
    let undos = r.doc.undo_count();
    let done = r.model(
        "r3",
        block_step(
            json!({"op":"insert_block","definition":"Bolt","point":point,
            "rotation_degrees":degrees,"axis":axis,"scale":scale}),
        ),
        true,
    );
    assert_eq!(done["is_error"], false, "{done}");
    assert_eq!(r.doc.undo_count(), undos + 1, "one Undo record");
    let block = done["output"]["block"].clone();
    check(matrix(&block["transform"]));
    let read = |r: &mut Rig| {
        page(r, "narwhal.block_instances", "instances")
            .into_iter()
            .find(|x| x["object_id"] == block["object_id"])
    };
    check(matrix(&read(&mut r).unwrap()["transform"]));

    let dir = Scratch::new("blocks");
    let path = dir.0.join("blocks.3dm");
    r.doc.save_3dm(&path).unwrap();
    let reopened = Document::open_3dm(&path).unwrap();
    let id = Id::parse_uuid(block["object_id"].as_str().unwrap()).unwrap();
    let x = reopened
        .object(id)
        .unwrap()
        .geometry
        .instance
        .clone()
        .unwrap()
        .xform;
    check([0, 1, 2, 3].map(|i| [0, 1, 2, 3].map(|j| x[i * 4 + j])));

    r.doc.undo().unwrap();
    assert!(read(&mut r).is_none());
}

/// #1260 acceptance 4: a missing definition is refused by name before review; so are
/// block creations that would take a used name or an unavailable object.
#[test]
fn block_refusals_name_the_block_and_change_nothing() {
    if !require_opennurbs() {
        return;
    }
    let mut r = Rig::new(true);
    let b = new_box(&mut r, "r1", [0.0; 3]);
    create_block(&mut r, "r2", "Bolt", [0.0; 3], &[&b]);
    let free = new_box(&mut r, "r3", [20.0, 0.0, 0.0]);
    let undos = r.doc.undo_count();
    let ask = |r: &mut Rig, rid: &str, action: Value| {
        let v = r.ok(
            "narwhal.model",
            json!({"request_id":rid,"batch":block_step(action)}),
        );
        assert_eq!(v["status"], "refused", "{v}");
        assert!(r.auto.pending_review().is_none());
        (
            v["code"].as_str().unwrap().to_string(),
            v["name"].as_str().unwrap().to_string(),
        )
    };
    let insert = json!({"op":"insert_block","definition":"Nut","point":[0,0,0],
        "rotation_degrees":0,"axis":[0,0,1],"scale":[1,1,1]});
    assert_eq!(
        ask(&mut r, "x1", insert),
        ("block_definition_not_found".into(), "Nut".into())
    );
    let make = |name: &str, id: &str| json!({"op":"create_block","name":name,"object_ids":[id],"base_point":[0,0,0]});
    for (rid, action, code) in [
        ("x2", make("BOLT", &free), "block_name_conflict"),
        ("x3", make("Nut", &b), "object_is_block_member"),
        (
            "x4",
            make("Nut", "00000000-0000-0000-0000-00000000beef"),
            "object_not_found",
        ),
    ] {
        assert_eq!(ask(&mut r, rid, action).0, code);
    }
    let layer = r.doc.layers()[0].clone();
    for (rid, locked, visible, code) in [
        ("x5", true, true, "object_locked"),
        ("x6", false, false, "object_hidden"),
    ] {
        let mut tx = r.doc.begin("layer");
        tx.set_layer(narwhal_host_document::Layer {
            locked,
            visible,
            ..layer.clone()
        })
        .unwrap();
        tx.commit();
        assert_eq!(ask(&mut r, rid, make("Nut", &free)).0, code);
        r.doc.undo().unwrap();
    }
    // The object itself locked or hidden, on a visible, unlocked layer.
    let free_id = Id::parse_uuid(&free).unwrap();
    for (rid, locked, code) in [
        ("x7", true, "object_locked"),
        ("x8", false, "object_hidden"),
    ] {
        let mut o = r.doc.object(free_id).unwrap().clone();
        if locked {
            o.attributes.set_locked(true).unwrap();
        } else {
            o.attributes.set_hidden(true).unwrap();
        }
        let mut tx = r.doc.begin("mode");
        tx.replace_object(o).unwrap();
        tx.commit();
        assert_eq!(ask(&mut r, rid, make("Nut", &free)).0, code);
        r.doc.undo().unwrap();
    }
    assert_eq!(r.doc.undo_count(), undos);
    assert_eq!(r.doc.blocks().len(), 1);
}

fn attributes_step(id: &str, source: &str, mut action: Value) -> Value {
    action["op"] = json!("attributes");
    action["source"] = json!(source);
    json!({"id":id,"name":id,"publish":true,"replace":source,"action":action})
}

fn user_text(doc: &Document, id: &str, key: &str) -> Option<String> {
    doc.object(Id::parse_uuid(id).unwrap())?
        .attributes
        .user_strings
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.clone())
}

fn saved_and_reopened(doc: &mut Document, name: &str) -> Document {
    let dir = Scratch::new(name);
    let path = dir.0.join("attributes.3dm");
    doc.save_3dm(&path).unwrap();
    Document::open_3dm(&path).unwrap()
}

/// #1259 acceptance 2 and 3: one batch names two objects and gives each two user-text keys
/// as one Undo step; the writes and a later key removal are in the saved .3dm.
#[test]
fn attributes_of_two_objects_are_one_undo_step_and_survive_3dm() {
    if !require_opennurbs() {
        return;
    }
    let mut r = Rig::new(true);
    let a = new_box(&mut r, "w1", [0.0; 3]);
    let b = new_box(&mut r, "w2", [20.0, 0.0, 0.0]);
    let write = |id: &str, source: &str, name: &str| {
        attributes_step(
            id,
            source,
            json!({"name":name,"user_text":{"part":name,"material":"steel"}}),
        )
    };
    let before = r.doc.undo_count();
    let done = r.model(
        "w3",
        json!({"label":"Name","steps":[write("a", &a, "Left"), write("b", &b, "Right")]}),
        true,
    );
    assert_eq!(done["is_error"], false, "{done}");
    assert_eq!(r.doc.undo_count(), before + 1, "one Undo step");
    let written = |doc: &Document| {
        for (id, name) in [(&a, "Left"), (&b, "Right")] {
            let o = doc.object(Id::parse_uuid(id).unwrap()).unwrap();
            assert_eq!(o.attributes.name, name);
            assert_eq!(user_text(doc, id, "part").as_deref(), Some(name));
            assert_eq!(user_text(doc, id, "material").as_deref(), Some("steel"));
        }
    };
    written(&r.doc);
    written(&saved_and_reopened(&mut r.doc, "attrs-two"));
    // A .3dm file compares keys without case: "part" takes the place of the box's "Part".
    assert_eq!(user_text(&r.doc, &a, "Part"), None);

    r.doc.undo().unwrap();
    for id in [&a, &b] {
        assert_eq!(user_text(&r.doc, id, "part"), None, "one Undo takes both");
        assert_eq!(user_text(&r.doc, id, "material"), None);
    }
    r.doc.redo().unwrap();

    let remove = attributes_step("r", &a, json!({"user_text":{"material":null}}));
    let done = r.model("w4", json!({"label":"Remove","steps":[remove]}), true);
    assert_eq!(done["is_error"], false, "{done}");
    let reopened = saved_and_reopened(&mut r.doc, "attrs-removed");
    assert_eq!(user_text(&reopened, &a, "material"), None);
    assert_eq!(user_text(&reopened, &a, "part").as_deref(), Some("Left"));
    assert_eq!(
        user_text(&reopened, &b, "material").as_deref(),
        Some("steel")
    );
}

/// #1259 acceptance 4: nothing is written without approval, and a value over a size limit
/// is refused with the limit named.
#[test]
fn attribute_writes_need_approval_and_oversize_values_name_the_limit() {
    if !require_opennurbs() {
        return;
    }
    let mut r = Rig::new(true);
    let a = new_box(&mut r, "l1", [0.0; 3]);
    let state = r.doc.edit_state();
    let batch = |action: Value| json!({"label":"Set","steps":[attributes_step("a", &a, action)]});

    let staged = r.ok(
        "narwhal.model",
        json!({"request_id":"l2","batch":batch(json!({"name":"Never"}))}),
    );
    assert_eq!(staged["status"], "awaiting_local_review");
    assert_eq!(
        r.doc.edit_state(),
        state,
        "nothing is written before review"
    );
    let facts = r.facts.clone();
    r.auto.decide(&mut r.doc, &facts, false).unwrap();
    assert_eq!(r.doc.edit_state(), state, "a denied write changes nothing");

    let many: serde_json::Map<String, Value> =
        (0..17).map(|i| (format!("k{i}"), json!("v"))).collect();
    for (rid, action, code) in [
        (
            "l3",
            json!({"name":"n".repeat(97)}),
            "attributes_name_over_96_bytes",
        ),
        (
            "l4",
            json!({"user_text":{"k":"v".repeat(1025)}}),
            "user_text_value_over_1024_bytes",
        ),
        (
            "l5",
            json!({"user_text":{"k".repeat(65):"v"}}),
            "invalid_user_text_key_1_to_64_bytes",
        ),
        ("l6", json!({"user_text":many}), "user_text_over_16_keys"),
    ] {
        let v = r.ok(
            "narwhal.model",
            json!({"request_id":rid,"batch":batch(action)}),
        );
        assert_eq!(v["status"], "refused", "{v}");
        assert_eq!(v["code"], code);
        assert!(r.auto.pending_review().is_none());
    }
    assert_eq!(r.doc.edit_state(), state);
}

/// A write is refused before review for each unavailable object or target layer.
#[test]
fn attribute_write_refusals_change_nothing() {
    if !require_opennurbs() {
        return;
    }
    let mut r = Rig::new(true);
    let member = new_box(&mut r, "n1", [0.0; 3]);
    create_block(&mut r, "n2", "Bolt", [0.0; 3], &[&member]);
    let free = new_box(&mut r, "n3", [20.0, 0.0, 0.0]);
    let free_id = Id::parse_uuid(&free).unwrap();
    let ask = |r: &mut Rig, rid: &str, source: &str, action: Value| {
        let state = r.doc.edit_state();
        let v = r.ok(
            "narwhal.model",
            json!({"request_id":rid,
                "batch":{"label":"Set","steps":[attributes_step("a", source, action)]}}),
        );
        assert_eq!(v["status"], "refused", "{v}");
        assert!(r.auto.pending_review().is_none());
        assert_eq!(r.doc.edit_state(), state);
        v["code"].as_str().unwrap().to_string()
    };
    let name = || json!({"name":"X"});
    let unknown = "00000000-0000-4000-8000-00000000beef";
    assert_eq!(ask(&mut r, "y1", unknown, name()), "object_not_found");
    assert_eq!(ask(&mut r, "y2", &member, name()), "object_is_block_member");
    assert_eq!(
        ask(&mut r, "y3", &free, json!({"layer_id":unknown})),
        "layer_not_found"
    );

    // The object's own layer locked, then hidden.
    let layer = r.doc.layers()[0].clone();
    for (rid, locked, visible, code) in [
        ("y4", true, true, "object_locked"),
        ("y5", false, false, "object_hidden"),
    ] {
        let mut tx = r.doc.begin("layer");
        tx.set_layer(narwhal_host_document::Layer {
            locked,
            visible,
            ..layer.clone()
        })
        .unwrap();
        tx.commit();
        assert_eq!(ask(&mut r, rid, &free, name()), code);
        r.doc.undo().unwrap();
    }
    // The object itself locked or hidden, on a visible, unlocked layer.
    for (rid, locked, code) in [
        ("y6", true, "object_locked"),
        ("y7", false, "object_hidden"),
    ] {
        let mut o = r.doc.object(free_id).unwrap().clone();
        if locked {
            o.attributes.set_locked(true).unwrap();
        } else {
            o.attributes.set_hidden(true).unwrap();
        }
        let mut tx = r.doc.begin("mode");
        tx.replace_object(o).unwrap();
        tx.commit();
        assert_eq!(ask(&mut r, rid, &free, name()), code);
        r.doc.undo().unwrap();
    }
    // A locked target layer.
    let target = narwhal_host_document::Layer {
        id: Id::new_random(),
        name: "Fixed".into(),
        locked: true,
        ..layer
    };
    let target_id = target.id.to_uuid_string();
    let mut tx = r.doc.begin("target");
    tx.add_layer(target).unwrap();
    tx.commit();
    assert_eq!(
        ask(&mut r, "y8", &free, json!({"layer_id":target_id})),
        "target_layer_locked"
    );
}

/// #1584: the receipt timeline the MCP server advertises in modeling scope answers (an
/// empty one on a fresh session, then the staged batch) instead of closing the bridge.
#[test]
fn receipt_timeline_answers_and_keeps_the_bridge_open() {
    if !require_opennurbs() {
        return;
    }
    let mut r = Rig::new(true);
    let empty = r.ok("narwhal.receipt_timeline", json!({}));
    assert!(empty.is_object(), "{empty}");
    assert_eq!(
        r.err("narwhal.receipt_timeline", json!({"x":1})),
        "invalid_arguments"
    );
    // The bridge still serves the next call.
    assert_eq!(
        r.ok("narwhal.document_summary", json!({}))["object_count"],
        0
    );
    let staged = r.ok(
        "narwhal.model",
        json!({"request_id":"tl-1","batch":step("c","Circle",true,Value::Null,
            json!({"op":"circle","center":[0,0,0],"radius":1}))}),
    );
    assert_eq!(staged["status"], "awaiting_local_review", "{staged}");
    let timeline = r.ok("narwhal.receipt_timeline", json!({}));
    assert_ne!(timeline, empty, "{timeline}");
}

/// #1585: a batch left undecided past its review deadline drops its card and frees the
/// host, so a fresh request stages; the expired one stays finished (`modeling_expired`).
#[test]
fn an_expired_review_clears_its_card_and_the_busy_host() {
    if !require_opennurbs() {
        return;
    }
    let mut r = Rig::new(true);
    r.auto
        .shorten_review_lifetime_for_tests(std::time::Duration::from_millis(30));
    let circle = |c: f64| {
        step(
            "c",
            "Circle",
            true,
            Value::Null,
            json!({"op":"circle","center":[0,0,c],"radius":15}),
        )
    };
    let staged = r.ok(
        "narwhal.model",
        json!({"request_id":"exp-1","batch":circle(0.0)}),
    );
    assert_eq!(staged["status"], "awaiting_local_review", "{staged}");
    assert!(r.auto.pending_review().is_some());
    std::thread::sleep(std::time::Duration::from_millis(60));
    let done = r.ok("narwhal.model_result", json!({"request_id":"exp-1"}));
    assert_eq!(
        done["result"]["output"]["code"], "modeling_expired",
        "{done}"
    );
    r.frame();
    assert!(r.auto.pending_review().is_none(), "the expired card stays");
    let next = r.ok(
        "narwhal.model",
        json!({"request_id":"exp-2","batch":circle(85.0)}),
    );
    assert_eq!(next["status"], "awaiting_local_review", "{next}");
    // Expiry noticed by the frame alone (no poll) frees the host too.
    std::thread::sleep(std::time::Duration::from_millis(60));
    r.frame();
    assert!(
        r.auto.pending_review().is_none(),
        "unpolled expiry keeps the card"
    );
    let third = r.ok(
        "narwhal.model",
        json!({"request_id":"exp-3","batch":circle(5.0)}),
    );
    assert_eq!(third["status"], "awaiting_local_review", "{third}");
}

/// Every tool the MCP server advertises, in both scopes, answers at once: a result, or
/// an error naming why. None closes the session or leaves the call unanswered (a call
/// outside the host's allowlist used to close the channel, wedging the client).
#[test]
fn every_advertised_tool_answers_or_is_refused_by_name() {
    if !require_opennurbs() {
        return;
    }
    let reads: Vec<&str> = narwhal_automation::catalog::READS
        .iter()
        .map(|(name, _, _)| *name)
        .chain(["narwhal.capabilities"])
        .collect();
    for modeling in [false, true] {
        let mut r = Rig::new(modeling);
        let mut advertised = reads.clone();
        if modeling {
            advertised.extend(narwhal_automation::modeling::mcp_modeling_tools());
        }
        for tool in advertised {
            assert!(
                r.auto.tools().iter().any(|t| t == tool),
                "{tool} is advertised but not admitted (modeling={modeling})"
            );
            // events_wait with a valid revision could wait; an empty object never does.
            let (kind, v) = r.call(tool, json!({}));
            assert!(!r.service.closed(), "{tool} closed the session");
            if kind == "error" {
                let code = v.as_str().unwrap();
                assert_ne!(code, "read_failed", "{tool}: an unnamed failure");
            }
            // The session still serves the next call.
            r.ok("narwhal.application_info", json!({}));
        }
    }
}

/// The tools this host does not serve yet are refused by name, whatever the arguments.
#[test]
fn unserved_tools_are_refused_as_not_implemented() {
    if !require_opennurbs() {
        return;
    }
    let mut r = Rig::new(true);
    for tool in [
        "narwhal.capture_view",
        "narwhal.capture_view_result",
        "narwhal.export",
        "narwhal.export_result",
        "narwhal.save_as",
        "narwhal.open",
        "narwhal.import",
        "narwhal.file_action_result",
        "narwhal.curve_samples",
        "narwhal.compare_curves",
        "narwhal.surface_net_variation",
        "narwhal.reconcile_resume",
        "narwhal.compare_candidates",
        "narwhal.curve_detail_page",
        "narwhal.surface_samples",
        "narwhal.section_curve_family",
        "narwhal.loft_input_report",
        "narwhal.rail_pipe_design",
        "narwhal.frame",
        "narwhal.select",
        "narwhal.measure",
        "narwhal.clearance_report",
        "narwhal.revolved_profile_design",
        "narwhal.negative_space_design",
        // narwhal.receipt_timeline is served (#1584, receipt_timeline_answers_and_keeps_the_bridge_open).
        "narwhal.pinned_read",
        "narwhal.recipe_lineage",
        "narwhal.draft",
        "narwhal.parameter_template",
        "narwhal.parameter_answers",
        "narwhal.commands",
        "narwhal.context_pack",
        "narwhal.operations",
    ] {
        assert_eq!(r.err(tool, json!({})), "tool_not_implemented", "{tool}");
        assert_eq!(
            r.err(tool, json!({"request_id":"cap-1","object_id":S})),
            "tool_not_implemented",
            "{tool}"
        );
    }
    // A metadata-only session refuses the unserved reads by name too.
    let mut m = Rig::new(false);
    assert_eq!(m.err("narwhal.commands", json!({})), "tool_not_implemented");
    assert!(!m.auto.tools().iter().any(|t| t == "narwhal.capture_view"));
}

struct EchoInspector;
impl narwhal_host_automation::Inspector for EchoInspector {
    fn inspect(
        &self,
        doc: &Document,
        object_id: &str,
        revision: Option<String>,
    ) -> Result<Value, &'static str> {
        let known = Id::parse_uuid(object_id).is_some_and(|id| doc.object(id).is_some());
        Ok(json!({"object_id":object_id,"known":known,"revision_token":revision}))
    }
}

/// `narwhal.inspect` validates its arguments, hands the object and its revision witness to
/// the host's exact inspector, and without one is refused by name, never approximated.
#[test]
fn inspect_reaches_the_host_inspector_or_is_refused_by_name() {
    if !require_opennurbs() {
        return;
    }
    let mut r = Rig::new(true);
    let id = new_box(&mut r, "ib", [0.0, 0.0, 0.0]);
    assert_eq!(
        r.err("narwhal.inspect", json!({"object_id":id})),
        "tool_not_implemented"
    );
    r.auto.set_inspector(Box::new(EchoInspector));
    let out = r.ok("narwhal.inspect", json!({"object_id":id}));
    assert_eq!(out["object_id"], id.as_str());
    assert_eq!(out["known"], true);
    let witness = r.auto.revision_witness(&r.doc, &id).unwrap();
    assert_eq!(out["revision_token"], witness.as_str());
    assert_eq!(r.err("narwhal.inspect", json!({})), "invalid_arguments");
    assert_eq!(
        r.err("narwhal.inspect", json!({"object_id":"not-a-uuid"})),
        "invalid_arguments"
    );
    r.facts.ui_ready = false;
    assert_eq!(
        r.err("narwhal.inspect", json!({"object_id":id})),
        "application_unavailable"
    );
}

/// #1597: the capabilities manifest lists exactly the tools the server advertises (one
/// table: `modeling::mcp_tool_names`), the poll companions included, and an entry is
/// executable exactly when dispatch serves it: a tool refused as not implemented is
/// marked so with that code, and an executable one is never refused as unknown,
/// not allowed or not implemented.
#[test]
fn the_manifest_lists_what_is_advertised_and_says_what_dispatch_does() {
    if !require_opennurbs() {
        return;
    }
    use narwhal_automation::capability_manifest::mcp_entry_name;
    for modeling in [false, true] {
        let mut r = Rig::new(modeling);
        let manifest = r.ok("narwhal.capabilities", json!({}));
        let entries = manifest["entries"].as_array().unwrap().clone();
        let listed: Vec<String> = entries
            .iter()
            .map(|e| e["name"].as_str().unwrap().to_string())
            .collect();
        let advertised: Vec<String> = narwhal_automation::modeling::mcp_tool_names(modeling)
            .into_iter()
            .map(mcp_entry_name)
            .collect();
        assert_eq!(listed, advertised, "modeling={modeling}");
        if modeling {
            for poll in ["narwhal_model_result", "narwhal_model_cancel"] {
                let e = entries.iter().find(|e| e["name"] == poll).unwrap();
                assert_eq!(e["executable"], true, "{e}");
            }
        }
        for (entry, tool) in entries
            .iter()
            .zip(narwhal_automation::modeling::mcp_tool_names(modeling))
        {
            let (kind, v) = r.call(tool, json!({}));
            let code = if kind == "error" {
                v.as_str().unwrap_or("").to_string()
            } else {
                String::new()
            };
            let blockers = entry["blockers"].as_array().unwrap();
            if code == "tool_not_implemented" {
                assert_eq!(entry["executable"], false, "{tool}: {entry}");
                assert!(
                    blockers.iter().any(|b| b == "tool_not_implemented"),
                    "{tool}: {entry}"
                );
            }
            if entry["executable"] == true {
                assert!(
                    !matches!(code.as_str(), "tool_not_allowed" | "tool_not_implemented")
                        && !code.contains("Unknown tool"),
                    "{tool} is executable in the manifest but dispatch says {code}"
                );
            }
        }
    }
}

/// #83: the summary's revision is another one after every change, undo and redo, and the same
/// while nothing changes.
#[test]
fn the_document_revision_follows_every_change_undo_and_redo() {
    if !require_opennurbs() {
        return;
    }
    let mut r = Rig::new(true);
    let read = |r: &mut Rig| {
        let revision = r.ok("narwhal.document_summary", json!({}))["revision"].clone();
        let again = r.ok("narwhal.document_summary", json!({}))["revision"].clone();
        assert_eq!(revision, again, "nothing changed between two reads");
        let parts = r.ok("narwhal.components", json!({}));
        assert_eq!(
            parts["document_revision"], revision,
            "both reads name one document"
        );
        let revision = revision.as_str().expect("a token").to_string();
        assert!(revision.starts_with("document:"), "{revision}");
        revision
    };
    let mut seen = vec![read(&mut r)];
    let boxed = step(
        "b",
        "Box",
        true,
        Value::Null,
        json!({"op":"box","origin":[1,2,3],"size":[4,5,6]}),
    );
    let made = r.model("box1", boxed, true);
    let id = made["output"]["objects"][0]["object_id"].clone();
    seen.push(read(&mut r));
    let moved = step(
        "m",
        "Box",
        true,
        id.clone(),
        json!({"op":"transform","source":id,"translation":[10,0,0],
            "scale":[1,1,1],"center":[0,0,0],"rotation_degrees":0,"axis":[0,0,1]}),
    );
    assert_eq!(r.model("move1", moved, true)["is_error"], false);
    seen.push(read(&mut r));
    r.doc.undo().unwrap();
    seen.push(read(&mut r));
    r.doc.redo().unwrap();
    seen.push(read(&mut r));
    let distinct: std::collections::HashSet<_> = seen.iter().collect();
    assert_eq!(distinct.len(), 5, "start, add, move, undo, redo: {seen:?}");

    // New or Open starts another document, whose own counter may read the same.
    let token = |generation| {
        let facts = HostFacts {
            document_generation: generation,
            ..Default::default()
        };
        r.auto.document_revision(&r.doc, &facts)
    };
    assert_eq!(token(1), token(1));
    assert_ne!(token(1), token(2), "another document");
}

/// #83: without a part selection from the host the read says so, and a part that the exact
/// shape does not number has a code and no index.
#[test]
fn components_are_unavailable_rather_than_guessed() {
    if !require_opennurbs() {
        return;
    }
    use narwhal_host_automation::SelectedPart;
    use narwhal_host_document::SubObjectKind;
    let mut r = Rig::new(true);
    let none = r.ok("narwhal.components", json!({}));
    assert_eq!(
        (&none["available"], &none["reason"]),
        (&json!(false), &json!("component_snapshot_not_connected"))
    );
    assert!(none.get("components").is_none(), "{none}");

    r.facts.parts = Some(Vec::new());
    let empty = r.ok("narwhal.components", json!({}));
    assert_eq!(
        (
            &empty["available"],
            &empty["components"],
            &empty["total_count"]
        ),
        (&json!(true), &json!([]), &json!(0))
    );

    let boxed = step(
        "b",
        "Box",
        true,
        Value::Null,
        json!({"op":"box","origin":[0,0,0],"size":[1,1,1]}),
    );
    let made = r.model("box1", boxed, true);
    let id = made["output"]["objects"][0]["object_id"].as_str().unwrap();
    let part = |object, index| SelectedPart {
        object,
        kind: SubObjectKind::Edge,
        index,
    };
    let gone = Id::new_random();
    r.facts.parts = Some(vec![
        part(Id::parse_uuid(id).unwrap(), None),
        part(gone, Some(1)),
    ]);
    let read = r.ok("narwhal.components", json!({}));
    assert_eq!(
        read["components"],
        json!([
            {"object_id":id,"kind":"edges","available":false,"code":"exact_geometry_required"},
            {"object_id":gone.to_uuid_string(),"kind":"edges","available":false,
                "code":"object_not_found"},
        ])
    );

    r.facts.parts = Some(vec![part(gone, Some(1)); 65]);
    let many = r.ok("narwhal.components", json!({}));
    assert_eq!(many["components"].as_array().unwrap().len(), 64);
    assert_eq!(
        (&many["total_count"], &many["truncated"]),
        (&json!(65), &json!(true))
    );
    assert_eq!(
        r.err("narwhal.components", json!({"x":1})),
        "invalid_arguments"
    );
}
