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
use narwhal_host_automation::{HostAutomation, Produced, Producer, Solid};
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
impl Producer for HostSolids {
    fn supports(&self, solid: &str) -> bool {
        solid == "box"
            || (cfg!(feature = "exact") && matches!(solid, "sphere" | "cylinder" | "cone"))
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

/// The approval card's text for a pending batch.
pub fn card_text(r: &Review) -> String {
    format!("AI request {}: {}", r.request_id, r.label)
}
