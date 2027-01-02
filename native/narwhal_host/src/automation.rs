// SPDX-License-Identifier: GPL-3.0-or-later
//! The AI/MCP link: `narwhal_host_automation` serves the launcher's tool calls against
//! the authoritative document. Each frame the host fills [`HostFacts`], pumps the
//! service, performs the queued view/panel/layer actions, and shows the pending batch as
//! an approval card whose buttons call `decide` (App::automation_frame / decide_review).
//!
//! The launcher hands over the channel the same way it does for the Blender host:
//! `NARWHAL_AUTOMATION_OPT_IN`, `NARWHAL_AUTOMATION_FD`, `NARWHAL_AUTOMATION_SESSION`
//! (narwhal3d/automation_host.py). The environment is consumed once.

use narwhal_automation::host_service::{Channel, Service};
use narwhal_host_automation::{Bevel, HostAutomation, Op, Produced, Producer, Solid};
use narwhal_host_document as hd;
use std::time::Instant;

pub use narwhal_host_automation::{HostAction, HostFacts, Panel, Review, ViewFact};

/// MEASURED (narwhal3d/automation_host.py): the two opt-in values.
pub const OPT_IN_READ_ONLY: &str = "new-app-read-only-v1";
pub const OPT_IN_MODELING: &str = "new-app-reviewed-modeling-v1";

/// Any channel, boxed (the inherited socket in the app, a fake in tests).
pub struct DynChannel(pub Box<dyn Channel>);
impl Channel for DynChannel {
    fn recv(&mut self, buf: &mut [u8]) -> std::io::Result<Option<usize>> {
        self.0.recv(buf)
    }
    fn send(&mut self, buf: &[u8]) -> std::io::Result<Option<usize>> {
        self.0.send(buf)
    }
    fn eof(&mut self) -> std::io::Result<bool> {
        self.0.eof()
    }
}

/// The host's exact solid producer: with the exact kernel every solid is an OCCT recipe
/// solid ([`analytic`]); without it, boxes are openNURBS `brep_box` (closed, no master). Every other solid is refused by name (no tessellation stand-ins).
pub struct HostSolids;
/// #1583: with the exact feature every solid (the box too) is an OCCT recipe master, so
/// a host built without the geometry core linked refuses them before review by name
/// (`native_solid_kernel_unavailable`) instead of failing after approval as
/// `modeling_solid_unverified`.
fn solid_supported(solid: &str, exact: bool, core_linked: bool) -> bool {
    if exact {
        core_linked
            && matches!(
                solid,
                "box"
                    | "sphere"
                    | "cylinder"
                    | "cone"
                    | "bevel"
                    | "boolean"
                    | "extrude"
                    | "revolve"
                    | "pipe"
                    | "loft"
            )
    } else {
        solid == "box"
    }
}

impl Producer for HostSolids {
    fn supports(&self, solid: &str) -> bool {
        solid_supported(
            solid,
            cfg!(feature = "exact"),
            hd::geometry_core_available(),
        )
    }
    fn solid(
        &mut self,
        doc: &hd::Document,
        solid: Solid,
        layer: hd::Id,
    ) -> Result<Produced, &'static str> {
        let (o, s) = match solid {
            // With the exact kernel a box is the Box command's OCCT recipe solid (6 PLANE
            // faces in its master), never a master-less openNURBS box whose bilinear
            // NURBS faces measure, boolean and export as `BSPLINE 6`.
            Solid::Box { .. } if cfg!(feature = "exact") => return analytic(doc, solid, layer),
            Solid::Box { origin, size } => (origin, size),
            other => return analytic(doc, other, layer),
        };
        if s.iter().any(|v| !(v.is_finite() && *v > 0.0)) {
            return Err("invalid_arguments");
        }
        let c = |dx: f64, dy: f64, dz: f64| [o[0] + dx, o[1] + dy, o[2] + dz];
        let corners = [
            c(0.0, 0.0, 0.0),
            c(s[0], 0.0, 0.0),
            c(s[0], s[1], 0.0),
            c(0.0, s[1], 0.0),
            c(0.0, 0.0, s[2]),
            c(s[0], 0.0, s[2]),
            c(s[0], s[1], s[2]),
            c(0.0, s[1], s[2]),
        ];
        let bytes = hd::build::brep_box(corners).map_err(|_| "read_failed")?;
        let object = doc.new_object(bytes, layer).map_err(|_| "read_failed")?;
        Ok(Produced {
            object,
            volume: s[0] * s[1] * s[2],
        })
    }
    fn bevel(
        &mut self,
        doc: &hd::Document,
        source: &hd::Object,
        bevel: &Bevel,
        layer: hd::Id,
    ) -> Result<Produced, &'static str> {
        bevelled(doc, source, bevel, layer)
    }
    fn op(
        &mut self,
        doc: &hd::Document,
        op: &Op<'_>,
        layer: hd::Id,
    ) -> Result<(Produced, bool), &'static str> {
        kernel_op(doc, op, layer)
    }
}

/// An exact solid operand's recipe: its own recipe when that replays to exactly its shape
/// (so the result's recipe tree stays a tree), else its exact master as a native leaf.
#[cfg(feature = "exact")]
fn operand(doc: &hd::Document, source: &hd::Object) -> Result<serde_json::Value, &'static str> {
    const NEED: &str = "command_exact_representation_required";
    let shape = match &source.master {
        Some(m) => m.bintools.clone(),
        None => doc.exact_shape_of(source.id).map_err(|_| NEED)?,
    };
    let own = source.geometry.recipe().filter(|r| {
        crate::exact::replay(r).is_ok_and(|b| hd::same_parts(&b, &shape).unwrap_or(false))
    });
    match own {
        Some(r) => serde_json::from_str(r).map_err(|_| "modeling_solid_unverified"),
        None => crate::app::native_master(&shape).map_err(|_| "modeling_solid_unverified"),
    }
}

/// A curve source (document object or unpublished intermediate) as the app's exact
/// NURBS curve; anything else is refused by name.
#[cfg(feature = "exact")]
fn curve_of(
    doc: &hd::Document,
    o: &hd::Object,
) -> Result<crate::document::NurbsCurve, &'static str> {
    let bytes = match doc.object(o.id) {
        Some(_) => doc.geometry_archive(o.id).map_err(|_| "object_not_found")?,
        None => match &o.geometry.payload {
            hd::Payload::Archive(b) => b.clone(),
            _ => return Err("curve_source_required"),
        },
    };
    match hd::display::decode(&bytes) {
        Ok(hd::display::DisplayGeometry::Curve(c)) => Ok(crate::document::NurbsCurve {
            order: c.order,
            knots: c.knots.clone(),
            cvs: c.cvs.clone(),
            rational: c.rational,
        }),
        _ => Err("curve_source_required"),
    }
}

/// MEASURED (the Extrude / Revolve / Pipe / Loft / Boolean commands' recipes, app.rs
/// `Effect::*`): the same OCCT recipe tree, replayed and measured. A result asked to be
/// solid must measure airtight; otherwise it is refused, never capped by guess.
#[cfg(feature = "exact")]
fn kernel_op(
    doc: &hd::Document,
    op: &Op<'_>,
    layer: hd::Id,
) -> Result<(Produced, bool), &'static str> {
    use serde_json::{json, Value};
    const UNVERIFIED: &str = "modeling_solid_unverified";
    let (recipe, want_solid) = match op {
        Op::Boolean { a, b, kind } => {
            let name = match kind {
                narwhal_host_automation::BooleanKind::Union => "UNION",
                narwhal_host_automation::BooleanKind::Difference => "DIFFERENCE",
                narwhal_host_automation::BooleanKind::Intersection => "INTERSECTION",
            };
            (
                json!({"kind":"boolean","op":name,"a":operand(doc, a)?,"b":operand(doc, b)?}),
                true,
            )
        }
        Op::Extrude {
            profile,
            dir,
            solid,
        } => {
            let c = curve_of(doc, profile)?;
            (
                json!({"kind":"extrusion","profile":crate::app::extrusion_profile(&c),
                    "dir":dir,"both":false,"solid":solid}),
                *solid,
            )
        }
        Op::Revolve {
            profile,
            origin,
            axis,
            angle,
            solid,
        } => {
            let c = curve_of(doc, profile)?;
            (
                json!({"kind":"revolve","profile":crate::app::curve_profile(&c),
                    "origin":origin,"axis":axis,"angle":angle}),
                *solid,
            )
        }
        Op::Pipe { rail, radius, cap } => {
            let c = curve_of(doc, rail)?;
            (
                json!({"kind":"pipe","rail":crate::app::curve_profile(&c),"radius":radius,
                    "cap": if *cap { "Flat" } else { "None" },"blend":"Local"}),
                *cap,
            )
        }
        Op::Loft { sections } => {
            let curves = sections
                .iter()
                .map(|o| curve_of(doc, o))
                .collect::<Result<Vec<_>, _>>()?;
            let curves: Vec<Value> = crate::app::align_loft_sections(&curves)
                .iter()
                .map(crate::app::nurbs_profile)
                .collect();
            (
                json!({"kind":"loft","curves":curves,"style":"Normal","closed":false}),
                false,
            )
        }
    };
    let text = recipe.to_string();
    let bytes = crate::exact::replay(&text).map_err(|_| "modeling_kernel_refused")?;
    let master = hd::Master::measure(bytes.into()).map_err(|_| UNVERIFIED)?;
    let airtight = master.summary.get("airtight") == Some(&json!(true));
    let volume = master.summary.get("volume").and_then(Value::as_f64);
    let solid = match (airtight, volume) {
        (true, Some(v)) if v.is_finite() && v > 0.0 => true,
        _ if want_solid => return Err(UNVERIFIED),
        _ => false,
    };
    let object = doc
        .object_from_master(master, layer, Some(&text))
        .map_err(|_| UNVERIFIED)?;
    Ok((
        Produced {
            object,
            volume: volume.unwrap_or(0.0),
        },
        solid,
    ))
}

#[cfg(not(feature = "exact"))]
fn kernel_op(_: &hd::Document, _: &Op<'_>, _: hd::Id) -> Result<(Produced, bool), &'static str> {
    Err("native_kernel_operation_unavailable")
}

/// The FilletEdge / ChamferEdge recipe on the source's own recipe. Edge indices are those of
/// the source's exact shape, so a recipe whose replay numbers any part differently is not
/// used: the exact master itself (`native_master`) is the operand then.
#[cfg(feature = "exact")]
fn bevelled(
    doc: &hd::Document,
    source: &hd::Object,
    bevel: &Bevel,
    layer: hd::Id,
) -> Result<Produced, &'static str> {
    use serde_json::{json, Value};
    const UNVERIFIED: &str = "modeling_solid_unverified";
    let shape = match &source.master {
        Some(m) => m.bintools.clone(),
        None => doc
            .exact_shape_of(source.id)
            .map_err(|_| "command_exact_representation_required")?,
    };
    let own = source.geometry.recipe().filter(|r| {
        crate::exact::replay(r).is_ok_and(|b| hd::same_parts(&b, &shape).unwrap_or(false))
    });
    let operand = match own {
        Some(r) => serde_json::from_str(r).map_err(|_| UNVERIFIED)?,
        None => crate::app::native_master(&shape).map_err(|_| UNVERIFIED)?,
    };
    let mut recipe = json!({"kind": if bevel.chamfer { "chamfer" } else { "fillet" },
        "a": operand, "size": bevel.size, "trim_and_join": true});
    if let Some(edges) = &bevel.edges {
        recipe["edges"] = json!(edges);
    }
    let text = recipe.to_string();
    let bytes = crate::exact::replay(&text).map_err(|_| "bevel_not_buildable")?;
    let master = hd::Master::measure(bytes.into()).map_err(|_| UNVERIFIED)?;
    let airtight = master.summary.get("airtight") == Some(&json!(true));
    let volume = master.summary.get("volume").and_then(Value::as_f64);
    let (true, Some(volume)) = (airtight, volume) else {
        return Err(UNVERIFIED);
    };
    let object = doc
        .object_from_master(master, layer, Some(&text))
        .map_err(|_| UNVERIFIED)?;
    Ok(Produced { object, volume })
}

#[cfg(not(feature = "exact"))]
fn bevelled(
    _: &hd::Document,
    _: &hd::Object,
    _: &Bevel,
    _: hd::Id,
) -> Result<Produced, &'static str> {
    Err("native_kernel_operation_unavailable")
}

/// MEASURED ai_modeling._construct: `bridge.make_sphere(center, r)` and
/// `make_cylinder` / `make_cone(base centre, r, h)` along world +Z -- the exact OCCT recipe
/// solids the Sphere/Cylinder/Cone commands record (the native host's `primitive_recipe`
/// with a world frame). The master is the replayed recipe, verified airtight with exactly
/// the analytic faces of its kind; anything else is refused, never tessellated.
#[cfg(feature = "exact")]
fn analytic(doc: &hd::Document, solid: Solid, layer: hd::Id) -> Result<Produced, &'static str> {
    use serde_json::{json, Value};
    let at = |c: [f64; 3]| json!([1, 0, 0, c[0], 0, 1, 0, c[1], 0, 0, 1, c[2], 0, 0, 0, 1]);
    let ok = |v: f64| v.is_finite() && v > 0.0;
    let (recipe, faces) = match solid {
        Solid::Sphere { center, radius } if ok(radius) => (
            json!({"kind":"sphere","radius":radius,"xform":at(center)}),
            json!({"SPHERE":1}),
        ),
        Solid::Cylinder {
            center,
            radius,
            height,
        } if ok(radius) && ok(height) => (
            json!({"kind":"cylinder","radius":radius,"height":height,"xform":at(center)}),
            json!({"CYLINDER":1,"PLANE":2}),
        ),
        Solid::Cone {
            center,
            radius,
            height,
        } if ok(radius) && ok(height) => (
            json!({"kind":"cone","radius":radius,"height":height,"xform":at(center)}),
            json!({"CONE":1,"PLANE":1}),
        ),
        Solid::Box { origin, size } if size.iter().all(|v| ok(*v)) => (
            json!({"kind":"box","dx":size[0],"dy":size[1],"dz":size[2],"xform":at(origin)}),
            json!({"PLANE":6}),
        ),
        _ => return Err("invalid_arguments"),
    };
    let text = recipe.to_string();
    let bytes = crate::exact::replay(&text).map_err(|_| "modeling_solid_unverified")?;
    let master = hd::Master::measure(bytes.into()).map_err(|_| "modeling_solid_unverified")?;
    let volume = master.summary.get("volume").and_then(Value::as_f64);
    let verified = master.summary.get("airtight") == Some(&json!(true))
        && master.summary.get("face_types") == Some(&faces);
    let (true, Some(volume)) = (verified, volume) else {
        return Err("modeling_solid_unverified");
    };
    let object = doc
        .object_from_master(master, layer, Some(&text))
        .map_err(|_| "modeling_solid_unverified")?;
    Ok(Produced { object, volume })
}

#[cfg(not(feature = "exact"))]
fn analytic(_: &hd::Document, _: Solid, _: hd::Id) -> Result<Produced, &'static str> {
    Err("native_solid_kernel_unavailable")
}

pub struct Automation {
    pub auto: HostAutomation,
    pub service: Service<DynChannel>,
}

impl Automation {
    pub fn new(
        channel: Box<dyn Channel>,
        session: &str,
        version: &str,
        modeling: bool,
    ) -> Result<Self, String> {
        let mut auto =
            HostAutomation::new(version, session, modeling).map_err(|e| e.to_string())?;
        auto.set_producer(Box::new(HostSolids));
        auto.set_inspector(Box::new(crate::ai::HostInspector));
        let service = Service::new(DynChannel(channel), session, auto.tools(), Instant::now())
            .ok_or("automation: invalid session")?;
        Ok(Self { auto, service })
    }

    /// The launcher's capability, if this process was given one; consumed once.
    #[cfg(unix)]
    pub fn from_env(version: &str) -> Option<Result<Self, String>> {
        use std::os::fd::{FromRawFd, OwnedFd};
        let opt = std::env::var("NARWHAL_AUTOMATION_OPT_IN").ok()?;
        let take = |k: &str| {
            let v = std::env::var(k).unwrap_or_default();
            // SAFETY: single-threaded startup, before the event loop spawns threads.
            unsafe { std::env::remove_var(k) };
            v
        };
        let _ = take("NARWHAL_AUTOMATION_OPT_IN");
        let (fd, session) = (
            take("NARWHAL_AUTOMATION_FD"),
            take("NARWHAL_AUTOMATION_SESSION"),
        );
        let modeling = match opt.as_str() {
            OPT_IN_MODELING => true,
            OPT_IN_READ_ONLY => false,
            _ => return Some(Err("automation: unknown opt-in".into())),
        };
        let fd: i32 = match fd.parse() {
            Ok(n) if n >= 3 => n,
            _ => return Some(Err("automation: bad descriptor".into())),
        };
        // SAFETY: the launcher passed this connected socket descriptor to us alone; we
        // take ownership once (the variable is removed above).
        let owned = unsafe { OwnedFd::from_raw_fd(fd) };
        let socket = narwhal_automation::host_service::unix::Socket(Some(owned));
        Some(Self::new(Box::new(socket), &session, version, modeling))
    }

    #[cfg(not(unix))]
    pub fn from_env(_: &str) -> Option<Result<Self, String>> {
        std::env::var_os("NARWHAL_AUTOMATION_OPT_IN")
            .map(|_| Err("automation_platform_not_qualified".into()))
    }

    pub fn pump(&mut self, doc: &mut hd::Document, facts: &HostFacts) {
        self.auto
            .pump(&mut self.service, doc, facts, Instant::now());
    }
}

/// The approval card's text for a pending batch: the request line, then one line per
/// staged step from `Review.summary` (model batches: `steps[]`; extension/save reviews:
/// a single step object) so the decision is made on what will actually happen, not on
/// the label alone (#1601). Step lines are capped; a missing or malformed summary
/// degrades to the single request line.
pub fn card_text(r: &Review) -> String {
    const MAX_STEPS: usize = 5;
    let mut text = format!("AI request {}: {}", r.request_id, r.label);
    let steps: Vec<&serde_json::Value> = match r.summary.get("steps").and_then(|s| s.as_array()) {
        Some(steps) => steps.iter().collect(),
        None if r.summary.get("op").is_some() => vec![&r.summary],
        None => Vec::new(),
    };
    for step in steps.iter().take(MAX_STEPS) {
        text.push('\n');
        text.push_str(&step_line(step));
    }
    if steps.len() > MAX_STEPS {
        text.push_str(&format!("\n... and {} more", steps.len() - MAX_STEPS));
    }
    text
}

/// One approval-card step line: `- <op> "<name>"`, plus the publish intent that fits
/// without dumping object UUIDs on the card (`(replaces existing)`, `(N targets)`).
fn step_line(step: &serde_json::Value) -> String {
    let op = step
        .get("op")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("step");
    let mut line = format!("- {op}");
    if let Some(name) = step.get("name").and_then(|v| v.as_str()) {
        if !name.trim().is_empty() {
            line.push_str(&format!(" \"{name}\""));
        }
    }
    if step
        .get("replace")
        .and_then(|v| v.as_str())
        .is_some_and(|s| !s.is_empty())
    {
        line.push_str(" (replaces existing)");
    }
    if let Some(targets) = step.get("targets").and_then(|v| v.as_array()) {
        if targets.len() > 1 {
            line.push_str(&format!(" ({} targets)", targets.len()));
        }
    }
    line
}

#[cfg(test)]
mod card_text_tests {
    use super::*;
    use narwhal_host_automation::ReviewKind;
    use serde_json::json;

    fn review(summary: serde_json::Value) -> Review {
        Review {
            request_id: "r1".into(),
            kind: ReviewKind::Model,
            label: "Box".into(),
            summary,
        }
    }

    #[test]
    fn box_step_is_listed_under_the_request_line() {
        let r = review(
            json!({"label":"Box","steps":[{"id":"b","name":"UX Test Box",
            "op":"box","publish":true,"replace":null,"targets":[]}]}),
        );
        let text = card_text(&r);
        let mut lines = text.lines();
        assert_eq!(lines.next(), Some("AI request r1: Box"));
        let step = lines.next().unwrap();
        assert!(step.contains("box"), "{step}");
        assert!(step.contains("UX Test Box"), "{step}");
        assert_eq!(lines.next(), None, "{text}");
    }

    #[test]
    fn replace_and_multiple_targets_render_their_intent() {
        let r = review(json!({"steps":[{"op":"transform","name":"Moved",
            "replace":"53d8da6a-739f-49fe-9c23-f61b2dc80112","targets":["a","b"]}]}));
        let text = card_text(&r);
        assert!(text.contains("(replaces existing)"), "{text}");
        assert!(text.contains("(2 targets)"), "{text}");
        assert!(
            !text.contains("53d8da6a"),
            "no UUID wall on the card: {text}"
        );
    }

    #[test]
    fn many_steps_are_capped_with_an_overflow_line() {
        let steps: Vec<_> = (0..7)
            .map(|i| json!({"op":"box","name":format!("B{i}"),"replace":null,"targets":[]}))
            .collect();
        let text = card_text(&review(json!({"steps": steps})));
        assert!(text.contains("... and 2 more"), "{text}");
        assert_eq!(text.lines().count(), 1 + 5 + 1, "{text}");
    }

    #[test]
    fn extension_style_single_step_summary_is_listed() {
        let text = card_text(&review(json!({"op":"save","format":"step"})));
        assert!(text.contains("- save"), "{text}");
    }

    #[test]
    fn missing_summary_falls_back_to_the_request_line() {
        assert_eq!(card_text(&review(json!({}))), "AI request r1: Box");
        assert_eq!(
            card_text(&review(json!({"steps": []}))),
            "AI request r1: Box"
        );
    }
}

/// #1261: faces, edges and vertices with stable indices, and bevels that target them.
#[cfg(all(test, feature = "exact"))]
mod sub_object_tests {
    use super::*;
    use narwhal_automation::host_service::Outcome;
    use serde_json::{json, Value};
    use std::f64::consts::PI;

    struct Rig {
        auto: HostAutomation,
        doc: hd::Document,
        facts: HostFacts,
        requests: usize,
    }

    impl Rig {
        fn new() -> Self {
            Self::on(crate::authority::Authority::new().unwrap().doc)
        }
        /// A new session on `doc`: nothing of an earlier session is kept.
        fn on(doc: hd::Document) -> Self {
            static SESSIONS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
            let n = SESSIONS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let mut auto = HostAutomation::new("0.37-test", &format!("{n:032x}"), true).unwrap();
            auto.set_producer(Box::new(HostSolids));
            auto.set_inspector(Box::new(crate::ai::HostInspector));
            let facts = HostFacts {
                ui_ready: true,
                current_layer: Some(doc.current_layer()),
                ..Default::default()
            };
            Rig {
                auto,
                doc,
                facts,
                requests: 0,
            }
        }
        fn add(&mut self, recipe: &Value) -> String {
            let text = recipe.to_string();
            let master = hd::Master::measure(crate::exact::replay(&text).unwrap().into()).unwrap();
            let layer = self.doc.current_layer();
            let object = self
                .doc
                .object_from_master(master, layer, Some(&text))
                .unwrap();
            let mut tx = self.doc.begin("fixture");
            let id = tx.add_object(object).unwrap();
            assert!(tx.commit());
            id.to_uuid_string()
        }
        fn call(&mut self, tool: &str, args: Value) -> Result<Value, String> {
            let args = args.to_string();
            match self
                .auto
                .execute(&mut self.doc, &self.facts, tool, args.as_bytes())
            {
                Outcome::Result(bytes) => Ok(serde_json::from_slice(&bytes).unwrap()),
                Outcome::Error(code) => Err(code),
                _ => panic!("{tool}: the session closed"),
            }
        }
        /// Every row of `kind`, over as many pages as it takes, and the revision.
        fn parts(&mut self, id: &str, kind: &str, limit: usize) -> (Vec<Value>, String) {
            let (mut rows, mut offset) = (Vec::new(), 0);
            loop {
                let page = self
                    .call(
                        "narwhal.sub_objects",
                        json!({"object_id":id,"kind":kind,"offset":offset,"limit":limit}),
                    )
                    .unwrap();
                assert_eq!(page["available"], true, "{page}");
                rows.extend(page[kind].as_array().unwrap().clone());
                let Some(next) = page["next_offset"].as_u64() else {
                    assert_eq!(page["total_count"], rows.len());
                    return (rows, page["source_revision"].as_str().unwrap().to_string());
                };
                offset = next;
            }
        }
        fn everything(&mut self, id: &str) -> [(Vec<Value>, String); 3] {
            ["faces", "edges", "vertices"].map(|kind| self.parts(id, kind, 32))
        }
        fn stage(&mut self, action: Value, replace: Option<&str>) -> Value {
            self.requests += 1;
            let request_id = format!("r{}", self.requests);
            self.call(
                "narwhal.model",
                json!({"request_id":request_id,"batch":{"label":"Bevel","steps":[{"id":"s",
                    "name":"Bevelled","publish":true,"replace":replace,"action":action}]}}),
            )
            .unwrap()
        }
        /// The local approval, then the result the client polls for.
        fn approve(&mut self) -> Value {
            let id = self.auto.pending_review().unwrap().request_id.clone();
            let decided = self.auto.decide(&mut self.doc, &self.facts, true);
            let polled = self
                .call("narwhal.model_result", json!({"request_id":id}))
                .unwrap();
            assert!(decided.is_ok() || polled["result"]["output"]["applied"] != true);
            polled["result"]["output"].clone()
        }
        fn summary(&self, id: &str) -> Value {
            let object = self.doc.object(hd::Id::parse_uuid(id).unwrap()).unwrap();
            Value::Object((*object.master.as_ref().unwrap().summary).clone())
        }
    }

    fn moved_to(x: f64, y: f64, z: f64) -> Value {
        json!([1, 0, 0, x, 0, 1, 0, y, 0, 0, 1, z, 0, 0, 0, 1])
    }
    /// A 10 x 10 x 10 box with one hole of radius 2 along Z through (3, 4).
    fn drilled() -> Value {
        json!({"kind":"boolean","op":"DIFFERENCE","a":{"kind":"box","dx":10,"dy":10,"dz":10},
            "b":{"kind":"cylinder","radius":2,"height":14,"xform":moved_to(3.0, 4.0, -2.0)}})
    }
    fn point(v: &Value) -> [f64; 3] {
        serde_json::from_value(v.clone()).unwrap()
    }
    fn near(a: [f64; 3], b: [f64; 3]) -> bool {
        (0..3).all(|k| (a[k] - b[k]).abs() < 1e-9)
    }
    /// The straight edge between two points, in either direction.
    fn line(edges: &[Value], a: [f64; 3], b: [f64; 3]) -> Option<u64> {
        edges
            .iter()
            .filter(|e| e["type"] == "LINE")
            .find(|e| {
                let (s, t) = (point(&e["start"]), point(&e["end"]));
                (near(s, a) && near(t, b)) || (near(s, b) && near(t, a))
            })
            .map(|e| e["index"].as_u64().unwrap())
    }
    fn fillet(source: &str, size: f64, edges: &[u64], revision: &str) -> Value {
        let refs: Vec<Value> = edges
            .iter()
            .map(|e| json!({"edge_index":e,"source_revision":revision}))
            .collect();
        json!({"op":"bevel","source":source,"size":size,"chamfer":false,"edges":refs})
    }

    /// `narwhal.inspect` over the MCP session measures the exact master: a drilled box is
    /// 6 planes and 1 cylinder, airtight, with the exact volume (never a facet estimate).
    #[test]
    fn mcp_inspect_reports_the_exact_master() {
        let mut r = Rig::new();
        let id = r.add(&drilled());
        let out = r.call("narwhal.inspect", json!({"object_id":id})).unwrap();
        assert_eq!(out["object_id"], id.as_str(), "{out}");
        assert_eq!(out["valid"], true, "{out}");
        assert_eq!(out["airtight"], true, "{out}");
        assert_eq!(out["solid"], true, "{out}");
        assert_eq!(out["face_types"], json!({"PLANE":6,"CYLINDER":1}), "{out}");
        let volume = out["volume"].as_f64().unwrap();
        assert!(
            (volume - (1000.0 - PI * 4.0 * 10.0)).abs() < 1e-6,
            "{volume}"
        );
        let witness = r.auto.revision_witness(&r.doc, &id).unwrap();
        assert_eq!(out["revision_token"], witness.as_str(), "{out}");
        assert!(out["edge_count"].as_u64().unwrap() > 0, "{out}");
        let missing = "00000000-0000-4000-8000-000000000001";
        let none = r
            .call("narwhal.inspect", json!({"object_id":missing}))
            .unwrap();
        assert_eq!(none["code"], "object_not_found", "{none}");
        assert_eq!(
            r.call("narwhal.inspect", json!({})).unwrap_err(),
            "invalid_arguments"
        );
    }

    /// Acceptance 1.
    #[test]
    fn a_drilled_box_reads_as_six_planes_and_one_exact_cylinder() {
        let mut r = Rig::new();
        let id = r.add(&drilled());
        // Pages of 3 give the same rows as one page.
        let (faces, revision) = r.parts(&id, "faces", 3);
        assert_eq!((faces.clone(), revision), r.parts(&id, "faces", 32));
        assert_eq!(faces.len(), 7);
        let indices: Vec<u64> = faces.iter().filter_map(|f| f["index"].as_u64()).collect();
        assert_eq!(indices, [1, 2, 3, 4, 5, 6, 7]);
        let mut planes: Vec<([i64; 3], f64)> = faces
            .iter()
            .filter(|f| f["type"] == "PLANE")
            .map(|f| {
                let (o, n) = (point(&f["origin"]), point(&f["normal"]));
                let offset = (0..3).map(|k| o[k] * n[k]).sum::<f64>();
                (n.map(|v| v.round() as i64), offset)
            })
            .collect();
        planes.sort_by_key(|p| p.0);
        let expected = [
            ([-1, 0, 0], 0.0),
            ([0, -1, 0], 0.0),
            ([0, 0, -1], 0.0),
            ([0, 0, 1], 10.0),
            ([0, 1, 0], 10.0),
            ([1, 0, 0], 10.0),
        ];
        assert_eq!(planes.len(), 6);
        for (got, want) in planes.iter().zip(expected) {
            assert_eq!(got.0, want.0);
            assert!((got.1 - want.1).abs() < 1e-12, "{got:?}");
        }
        let cylinders: Vec<&Value> = faces.iter().filter(|f| f["type"] == "CYLINDER").collect();
        let [hole] = cylinders[..] else {
            panic!("{faces:?}")
        };
        assert_eq!(hole["radius"], 2.0);
        assert_eq!(hole["concave"], true, "a hole, not a boss");
        let (o, d) = (point(&hole["axis_origin"]), point(&hole["axis_direction"]));
        assert_eq!([o[0], o[1]], [3.0, 4.0]);
        assert_eq!([d[0], d[1], d[2].abs()], [0.0, 0.0, 1.0]);

        // 12 box edges, 2 circles and the seam; every neighbour index is a real part.
        let (edges, _) = r.parts(&id, "edges", 32);
        let count = |t: &str| edges.iter().filter(|e| e["type"] == t).count();
        assert_eq!((edges.len(), count("LINE"), count("CIRCLE")), (15, 13, 2));
        for face in &faces {
            for e in face["edges"].as_array().unwrap() {
                let edge = &edges[e.as_u64().unwrap() as usize - 1];
                assert!(edge["faces"].as_array().unwrap().contains(&face["index"]));
            }
        }
        assert_eq!(r.parts(&id, "vertices", 32).0.len(), 10);
        assert_eq!(
            r.call(
                "narwhal.sub_objects",
                json!({"object_id":"00000000-0000-4000-8000-000000000099","kind":"faces",
                    "offset":0,"limit":1})
            ),
            Err("object_not_found".into())
        );
    }

    /// Acceptance 2: every row and the revision, in both file formats, for a primitive, a
    /// boolean, a fillet and a solid moved twice off the axes.
    #[test]
    fn indices_survive_save_reopen_and_edits_to_other_objects() {
        let mut r = Rig::new();
        let mut ids = vec![
            r.add(
                &json!({"kind":"box","dx":1.1,"dy":2.3,"dz":0.7,"xform":moved_to(0.1, 0.2, 0.3)}),
            ),
            r.add(&drilled()),
            r.add(&json!({"kind":"fillet","a":drilled(),"size":0.5,"edges":[1, 3]})),
        ];
        let (s, c) = 0.5f64.sin_cos();
        let turn = [
            c, -s, 0.0, 20.0, s, c, 0.0, 0.1, 0.0, 0.0, 1.0, 0.3, 0.0, 0.0, 0.0, 1.0,
        ];
        // Two moves replay as one composed placement: other bytes, the same shape.
        let source = hd::Id::parse_uuid(&ids[1]).unwrap();
        let mut copy = r.doc.transformed_object(source, &turn).unwrap();
        copy.id = hd::Id::new_random();
        let mut tx = r.doc.begin("turn");
        let twice = tx.add_object(copy).unwrap();
        assert!(tx.commit());
        let again = r.doc.transformed_object(twice, &turn).unwrap();
        let mut tx = r.doc.begin("turn again");
        tx.replace_object(again).unwrap();
        assert!(tx.commit());
        ids.push(twice.to_uuid_string());
        let before: Vec<_> = ids.iter().map(|id| r.everything(id)).collect();

        let other = r.add(&json!({"kind":"box","dx":1,"dy":1,"dz":1}));
        let (edges, revision) = r.parts(&other, "edges", 32);
        let edge = edges[0]["index"].as_u64().unwrap();
        r.stage(fillet(&other, 0.1, &[edge], &revision), Some(&other));
        assert_eq!(r.approve()["applied"], true);
        let mut tx = r.doc.begin("rename");
        tx.set_object_name(hd::Id::parse_uuid(&ids[0]).unwrap(), "Renamed")
            .unwrap();
        assert!(tx.commit());
        for (id, want) in ids.iter().zip(&before) {
            assert_eq!(&r.everything(id), want, "after an unrelated edit");
        }

        // Numbers may differ in the last bits after a replay; nothing else may.
        fn same(a: &Value, b: &Value) -> bool {
            match (a, b) {
                (Value::Number(x), Value::Number(y)) => {
                    (x.as_f64().unwrap() - y.as_f64().unwrap()).abs() < 1e-9
                }
                (Value::Array(x), Value::Array(y)) => {
                    x.len() == y.len() && x.iter().zip(y).all(|(p, q)| same(p, q))
                }
                (Value::Object(x), Value::Object(y)) => {
                    x.len() == y.len()
                        && x.iter().all(|(k, p)| y.get(k).is_some_and(|q| same(p, q)))
                }
                _ => a == b,
            }
        }
        let stem = std::env::temp_dir().join(format!("nw-sub-objects-{}", std::process::id()));
        for format in ["3dm", "narwhal"] {
            let path = stem.with_extension(format);
            let doc = if format == "3dm" {
                r.doc.save_3dm(&path).unwrap();
                let mut doc = hd::Document::open_3dm(&path).unwrap();
                let lost = doc.restore_masters(crate::exact::replay);
                assert!(lost.is_empty(), "{lost:?}");
                doc
            } else {
                r.doc.save_narwhal(&path).unwrap();
                hd::Document::open_narwhal(&path).unwrap()
            };
            let _ = std::fs::remove_file(&path);
            let mut reopened = Rig::on(doc);
            for (i, (id, want)) in ids.iter().zip(&before).enumerate() {
                for (got, want) in reopened.everything(id).iter().zip(want) {
                    assert_eq!(got.1, want.1, "{format}: revision of object {i}");
                    assert!(
                        same(&json!(got.0), &json!(want.0)),
                        "{format}: parts of object {i}"
                    );
                }
            }
            // An edge read before the save is still a target after it.
            let (edges, revision) = &before[1][1];
            let edge = line(edges, [10.0, 10.0, 0.0], [10.0, 10.0, 10.0]).unwrap();
            let staged = reopened.stage(fillet(&ids[1], 1.0, &[edge], revision), Some(&ids[1]));
            assert_eq!(staged["status"], "awaiting_local_review", "{staged}");
            assert_eq!(reopened.approve()["applied"], true);
        }
    }

    /// Acceptance 3, with either revision a read returns, and for a solid without a recipe.
    #[test]
    fn a_fillet_of_read_edges_applies_to_exactly_those_edges() {
        let corners = [[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]];
        let picked = [corners[1], corners[3]];
        for case in ["shape revision", "document revision", "no recipe"] {
            let mut r = Rig::new();
            let id = r.add(&drilled());
            let oid = hd::Id::parse_uuid(&id).unwrap();
            if case == "no recipe" {
                let o = r
                    .doc
                    .with_geometry_user_string(oid, hd::RECIPE_KEY, None)
                    .unwrap();
                let mut tx = r.doc.begin("strip");
                tx.replace_object(o).unwrap();
                assert!(tx.commit());
            }
            let (edges, mut revision) = r.parts(&id, "edges", 32);
            if case == "document revision" {
                revision = r.auto.revision_witness(&r.doc, &id).unwrap();
            }
            let upright =
                |edges: &[Value], c: [f64; 2]| line(edges, [c[0], c[1], 0.0], [c[0], c[1], 10.0]);
            let targets = picked.map(|c| upright(&edges, c).unwrap());
            let undos = r.doc.undo_count();
            let staged = r.stage(fillet(&id, 1.0, &targets, &revision), Some(&id));
            assert_eq!(
                staged["status"], "awaiting_local_review",
                "{case}: {staged}"
            );
            assert_eq!(r.doc.undo_count(), undos, "nothing before approval");
            let done = r.approve();
            assert_eq!(done["applied"], true, "{case}: {done}");
            let mut sorted = targets;
            sorted.sort_unstable();
            assert_eq!(done["objects"][0]["bevel_edges"], json!(sorted));
            assert_eq!(done["objects"][0]["object_id"], json!(id));
            assert_eq!(r.doc.undo_count(), undos + 1, "one Undo record");

            // Two new cylinders of radius 1, on the axes of the two picked edges only.
            let (faces, _) = r.parts(&id, "faces", 32);
            let mut axes: Vec<[f64; 2]> = faces
                .iter()
                .filter(|f| f["type"] == "CYLINDER" && f["radius"] == 1.0)
                .map(|f| {
                    assert_eq!(f["concave"], false);
                    let o = point(&f["axis_origin"]);
                    [o[0], o[1]].map(|v| (v * 1e9).round() / 1e9)
                })
                .collect();
            axes.sort_by(|a, b| a.partial_cmp(b).unwrap());
            assert_eq!(axes, [[1.0, 9.0], [9.0, 1.0]], "{case}");
            assert_eq!(faces.len(), 9);
            let (after, _) = r.parts(&id, "edges", 32);
            for c in corners {
                assert_eq!(upright(&after, c).is_none(), picked.contains(&c), "{c:?}");
            }
            let volume = r.summary(&id)["volume"].as_f64().unwrap();
            let want = 1000.0 - 40.0 * PI - 2.0 * (1.0 - PI / 4.0) * 10.0;
            assert!((volume - want).abs() < 1e-9, "{case}: {volume} {want}");

            r.doc.undo().unwrap();
            assert_eq!(r.parts(&id, "edges", 32).0, edges, "one Undo restores it");
        }
    }

    /// Acceptance 4: refused by name, before review, with nothing changed.
    #[test]
    fn an_index_read_before_a_shape_change_is_refused_as_stale() {
        let mut r = Rig::new();
        let id = r.add(&drilled());
        let (edges, old) = r.parts(&id, "edges", 32);
        let upright =
            |edges: &[Value], c: [f64; 2]| line(edges, [c[0], c[1], 0.0], [c[0], c[1], 10.0]);
        let first = upright(&edges, [10.0, 10.0]).unwrap();
        let second = upright(&edges, [0.0, 0.0]).unwrap();
        let refused = |r: &mut Rig, action: Value, code: &str| {
            let (state, undos) = (r.doc.edit_state(), r.doc.undo_count());
            let reply = r.stage(action, Some(&id));
            assert_eq!(reply["status"], "refused", "{reply}");
            assert_eq!(reply["code"], code, "{reply}");
            assert!(r.auto.pending_review().is_none());
            assert_eq!((r.doc.edit_state(), r.doc.undo_count()), (state, undos));
        };
        refused(
            &mut r,
            fillet(&id, 1.0, &[99], &old),
            "unknown_bevel_edge_index",
        );

        // A batch waiting for approval while the solid changes is not applied either.
        let staged = r.stage(fillet(&id, 1.0, &[second], &old), Some(&id));
        assert_eq!(staged["status"], "awaiting_local_review", "{staged}");
        let oid = hd::Id::parse_uuid(&id).unwrap();
        let up: [f64; 16] = serde_json::from_value(moved_to(0.0, 0.0, 0.001)).unwrap();
        let moved = r.doc.transformed_object(oid, &up).unwrap();
        let mut tx = r.doc.begin("move");
        tx.replace_object(moved).unwrap();
        assert!(tx.commit());
        let state = r.doc.edit_state();
        assert_ne!(r.approve()["applied"], true);
        assert_eq!(r.doc.edit_state(), state);
        const STALE: &str = "stale_bevel_source_revision";
        refused(&mut r, fillet(&id, 1.0, &[second], &old), STALE);
        r.doc.undo().unwrap();
        assert_eq!(r.parts(&id, "edges", 32).1, old, "the same shape again");

        let staged = r.stage(fillet(&id, 1.0, &[first], &old), Some(&id));
        assert_eq!(staged["status"], "awaiting_local_review", "{staged}");
        assert_eq!(r.approve()["applied"], true);
        // The old index still names an edge of the new solid, but not the one that was read.
        let (now, live) = r.parts(&id, "edges", 32);
        assert!(second as usize <= now.len());
        refused(&mut r, fillet(&id, 1.0, &[second], &old), STALE);
        // The same shape in another object has its own indices.
        let twin = r.add(&drilled());
        refused(&mut r, fillet(&twin, 1.0, &[second], &old), STALE);

        // One edge of a tangent chain cannot be filleted alone.
        let top = line(&now, [10.0, 0.0, 10.0], [10.0, 9.0, 10.0]).unwrap();
        refused(
            &mut r,
            fillet(&id, 0.2, &[top], &live),
            "bevel_tangent_edges_not_selected",
        );
    }

    /// Omitting `edges` bevels all of them, also on an unpublished solid of the batch.
    #[test]
    fn a_chamfer_of_every_edge_of_a_batch_step() {
        let mut r = Rig::new();
        let reply = r
            .call(
                "narwhal.model",
                json!({"request_id":"c1","batch":{"label":"Block","steps":[
                    {"id":"b","name":"Box","publish":false,"replace":null,
                        "action":{"op":"box","origin":[0,0,0],"size":[4,4,4]}},
                    {"id":"c","name":"Chamfered","publish":true,"replace":null,
                        "action":{"op":"bevel","source":"b","size":0.5,"chamfer":true}}]}}),
            )
            .unwrap();
        assert_eq!(reply["status"], "awaiting_local_review", "{reply}");
        let done = r.approve();
        assert_eq!(done["applied"], true, "{done}");
        let id = done["objects"][0]["object_id"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(r.doc.object_ids().len(), 1);
        assert_eq!(r.parts(&id, "faces", 32).0.len(), 6 + 12 + 8);
    }
}

#[cfg(test)]
mod kernel_op_tests {
    // The kernel helpers serve the exact-only tests; the default build keeps the refusals.
    #![cfg_attr(not(feature = "exact"), allow(dead_code, unused_imports))]
    //! The AI ops served by the recipe kernel, and the array/mirror master fix (ai-eval B1,
    //! B3, B4, B5, B7, B8).
    use super::*;
    use narwhal_automation::host_service::Outcome;
    use serde_json::{json, Value};
    use std::f64::consts::PI;

    struct Rig {
        auto: HostAutomation,
        doc: hd::Document,
        facts: HostFacts,
        n: usize,
    }

    impl Rig {
        fn new() -> Self {
            static SESSIONS: std::sync::atomic::AtomicU64 =
                std::sync::atomic::AtomicU64::new(1 << 40);
            let s = SESSIONS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let doc = crate::authority::Authority::new().unwrap().doc;
            let mut auto = HostAutomation::new("0.37-test", &format!("{s:032x}"), true).unwrap();
            auto.set_producer(Box::new(HostSolids));
            auto.set_inspector(Box::new(crate::ai::HostInspector));
            let facts = HostFacts {
                ui_ready: true,
                current_layer: Some(doc.current_layer()),
                ..Default::default()
            };
            Rig {
                auto,
                doc,
                facts,
                n: 0,
            }
        }
        fn call(&mut self, tool: &str, args: Value) -> Value {
            let args = args.to_string();
            match self
                .auto
                .execute(&mut self.doc, &self.facts, tool, args.as_bytes())
            {
                Outcome::Result(bytes) => serde_json::from_slice(&bytes).unwrap(),
                Outcome::Error(code) => json!({"error": code}),
                _ => panic!("{tool}: the session closed"),
            }
        }
        /// Stages `steps` (the last one published) and approves; the applied output.
        fn run(&mut self, steps: Value) -> Value {
            self.n += 1;
            let id = format!("k{}", self.n);
            let reply = self.call(
                "narwhal.model",
                json!({"request_id":id,"batch":{"label":"AI","steps":steps}}),
            );
            assert_eq!(reply["status"], "awaiting_local_review", "{reply}");
            let _ = self.auto.decide(&mut self.doc, &self.facts, true);
            let polled = self.call("narwhal.model_result", json!({"request_id":id}));
            let out = polled["result"]["output"].clone();
            assert!(out.is_object(), "{polled}");
            out
        }
        fn inspect(&mut self, id: &str) -> Value {
            self.call("narwhal.inspect", json!({"object_id":id}))
        }
        fn only(&mut self, out: &Value) -> Value {
            assert_eq!(out["applied"], true, "{out}");
            let objects = out["objects"].as_array().unwrap();
            let id = objects.last().unwrap()["object_id"]
                .as_str()
                .unwrap()
                .to_string();
            self.inspect(&id)
        }
    }

    fn step(id: &str, publish: bool, action: Value) -> Value {
        json!({"id":id,"name":id,"publish":publish,"replace":null,"action":action})
    }
    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() <= 1e-6 * b.abs().max(1.0)
    }
    fn lo(v: &Value) -> [f64; 3] {
        serde_json::from_value(v["bounds"][0].clone()).unwrap()
    }

    /// B3: every array/mirror copy of an exact solid measures at ITS place, not the
    /// source's (the copy used to keep the source master).
    #[cfg(feature = "exact")]
    #[test]
    fn array_and_mirror_copies_carry_moved_masters() {
        let mut r = Rig::new();
        let out = r.run(json!([step(
            "c",
            true,
            json!({"op":"cylinder",
            "center":[38,0,0],"radius":2,"height":5})
        )]));
        let src = out["objects"][0]["object_id"].as_str().unwrap().to_string();
        let out = r.run(json!([step(
            "a",
            true,
            json!({"op":"array","source":src,
            "kind":"polar","count":7,"axis_origin":[0,0,0],"axis_direction":[0,0,1],
            "angle_degrees":360})
        )]));
        assert_eq!(out["applied"], true, "{out}");
        let mut seen = vec![lo(&r.inspect(&src))];
        for o in out["objects"].as_array().unwrap() {
            let got = r.inspect(o["object_id"].as_str().unwrap());
            assert_eq!(got["face_types"], json!({"CYLINDER":1,"PLANE":2}), "{got}");
            let p = lo(&got);
            assert!(
                seen.iter().all(|q| (p[0] - q[0]).hypot(p[1] - q[1]) > 1.0),
                "a copy on top of another: {p:?} in {seen:?}"
            );
            seen.push(p);
        }
        assert_eq!(seen.len(), 8);
        let out = r.run(json!([step(
            "m",
            true,
            json!({"op":"mirror","source":src,
            "origin":[50,0,0],"normal":[1,0,0]})
        )]));
        let got = r.only(&out);
        assert!(
            close(lo(&got)[0], 60.0),
            "mirror of x 36..40 across 50: {got}"
        );
        assert!(
            close(got["volume"].as_f64().unwrap(), PI * 4.0 * 5.0),
            "{got}"
        );
    }

    /// What the in-app prompt says is refused is refused by name before review.
    #[test]
    fn thickness_is_refused_by_name_not_staged() {
        let mut r = Rig::new();
        let reply = r.call(
            "narwhal.model",
            json!({"request_id":"t1","batch":{"label":"Shell","steps":[
                step("b", false, json!({"op":"box","origin":[0,0,0],"size":[10,10,10]})),
                step("t", true, json!({"op":"thickness","source":"b","distance":1}))]}}),
        );
        assert_eq!(
            reply["code"], "native_kernel_operation_unavailable",
            "{reply}"
        );
        assert!(r.auto.pending_review().is_none(), "{reply}");
    }

    /// B1: a box minus a through cylinder is ONE exact drilled solid.
    #[cfg(feature = "exact")]
    #[test]
    fn boolean_difference_and_union_are_exact() {
        let mut r = Rig::new();
        let out = r.run(json!([
            step(
                "p",
                false,
                json!({"op":"box","origin":[0,0,0],"size":[60,40,5]})
            ),
            step(
                "h",
                false,
                json!({"op":"cylinder","center":[10,10,-1],"radius":2.25,"height":7})
            ),
            step(
                "d",
                true,
                json!({"op":"boolean","left":"p","right":"h","kind":"difference"})
            ),
        ]));
        let got = r.only(&out);
        assert_eq!(got["face_types"], json!({"PLANE":6,"CYLINDER":1}), "{got}");
        assert_eq!(got["airtight"], true, "{got}");
        let v = got["volume"].as_f64().unwrap();
        assert!(close(v, 12000.0 - PI * 2.25 * 2.25 * 5.0), "{v}");
        assert_eq!(r.doc.object_ids().len(), 1, "operands stay unpublished");
        let out = r.run(json!([
            step(
                "a",
                false,
                json!({"op":"box","origin":[0,0,0],"size":[60,40,5]})
            ),
            step(
                "b",
                false,
                json!({"op":"box","origin":[0,0,0],"size":[5,40,30]})
            ),
            step(
                "u",
                true,
                json!({"op":"boolean","left":"a","right":"b","kind":"union"})
            ),
        ]));
        let got = r.only(&out);
        assert_eq!(got["airtight"], true, "{got}");
        let v = got["volume"].as_f64().unwrap();
        assert!(close(v, 12000.0 + 5.0 * 40.0 * 25.0), "{v}");
    }

    /// B5/B4/B7/B8: extrude, revolve, pipe and loft of curve steps are exact.
    #[cfg(feature = "exact")]
    #[test]
    fn extrude_revolve_pipe_and_loft_are_exact() {
        let mut r = Rig::new();
        let circle = |c: [f64; 3], rad: f64| json!({"op":"circle","center":c,"radius":rad});
        let out = r.run(json!([
            step("c", false, circle([0.0, 0.0, 0.0], 4.0)),
            step(
                "e",
                true,
                json!({"op":"extrude","source":"c","distance":10,
                "direction":[0,0,1],"solid":true})
            ),
        ]));
        let got = r.only(&out);
        assert_eq!(got["face_types"], json!({"CYLINDER":1,"PLANE":2}), "{got}");
        assert!(
            close(got["volume"].as_f64().unwrap(), PI * 16.0 * 10.0),
            "{got}"
        );

        let out = r.run(json!([
            step("c", false, circle([20.0, 0.0, 0.0], 3.0)),
            step(
                "v",
                true,
                json!({"op":"revolve","source":"c","axis_start":[0,0,0],
                "axis_end":[0,1,0],"start_degrees":0,"end_degrees":360,"solid":true})
            ),
        ]));
        let got = r.only(&out);
        assert_eq!(got["face_types"], json!({"TORUS":1}), "{got}");
        let torus = 2.0 * PI * PI * 20.0 * 9.0;
        assert!(close(got["volume"].as_f64().unwrap(), torus), "{got}");

        let out = r.run(json!([
            step("c", false, circle([0.0, 0.0, 0.0], 20.0)),
            step(
                "p",
                true,
                json!({"op":"pipe","source":"c","radius":3,"cap":true})
            ),
        ]));
        let got = r.only(&out);
        assert_eq!(got["face_types"], json!({"TORUS":1}), "{got}");
        assert!(close(got["volume"].as_f64().unwrap(), torus), "{got}");

        let out = r.run(json!([
            step("a", false, circle([0.0, 0.0, 0.0], 3.0)),
            step("b", false, circle([0.0, 0.0, 2.0], 2.0)),
            step("c", false, circle([0.0, 0.0, 5.0], 1.0)),
            step("l", true, json!({"op":"loft","sections":["a","b","c"]})),
        ]));
        let got = r.only(&out);
        assert_eq!(got["valid"], true, "{got}");
        assert_eq!(got["airtight"], false, "a loft is an open skin: {got}");
        let faces = got["face_types"].as_object().unwrap();
        assert!(!faces.contains_key("PLANE") && faces.len() == 1, "{got}");
    }
}

#[cfg(test)]
mod solid_support_tests {
    use super::solid_supported;

    /// #1583: an exact build without the geometry core refuses every solid (box too)
    /// before review, rather than staging one that can only fail after approval.
    #[test]
    fn exact_solids_need_the_geometry_core_linked() {
        for solid in ["box", "sphere", "cylinder", "cone", "bevel"] {
            assert!(solid_supported(solid, true, true), "{solid}");
            assert!(!solid_supported(solid, true, false), "{solid}");
        }
        assert!(solid_supported("box", false, false));
        assert!(!solid_supported("sphere", false, true));
        assert!(!solid_supported("torus", true, true));
    }
}
