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

/// The host's exact solid producer: boxes as openNURBS `brep_box` (6 planar faces,
/// closed). Every other solid is refused by name (no tessellation stand-ins).
pub struct HostSolids;
impl Producer for HostSolids {
    fn supports(&self, solid: &str) -> bool {
        solid == "box"
    }
    fn solid(
        &mut self,
        doc: &hd::Document,
        solid: Solid,
        layer: hd::Id,
    ) -> Result<Produced, &'static str> {
        let Solid::Box { origin: o, size: s } = solid else {
            return Err("native_solid_kernel_unavailable");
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
