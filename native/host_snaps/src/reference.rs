// SPDX-License-Identifier: GPL-3.0-or-later
//! One-shot reference snaps, typed at a point prompt (MEASURED help
//! `user_interface/object_snaps`, "Reference object snaps" and "Object snaps on an
//! object"): each takes its own reference picks, then either hands the command a
//! point (Between), sets the base point for the next pick (From), or constrains the
//! next pick to a tracking line (Along, AlongParallel, PerpFrom, TangentFrom) or to
//! one curve (OnCrv), one surface face (OnSrf) or one mesh (OnMesh). The reference is
//! spent by the command's next pick.
//!
//! Every location is exact: tracking lines come from picked points and the curve's own
//! NURBS derivative; OnCrv evaluates the curve itself. Nothing here edits geometry.

use crate::curve::{add, cross, dot, norm, scale, sub};
use crate::{Curve, P3};

/// The reference snaps a point prompt accepts by name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefKind {
    Along,
    AlongParallel,
    Between,
    From,
    PerpFrom,
    TangentFrom,
    OnCrv,
    OnSrf,
    OnMesh,
}

impl RefKind {
    pub const ALL: [RefKind; 9] = [
        RefKind::Along,
        RefKind::AlongParallel,
        RefKind::Between,
        RefKind::From,
        RefKind::PerpFrom,
        RefKind::TangentFrom,
        RefKind::OnCrv,
        RefKind::OnSrf,
        RefKind::OnMesh,
    ];
    /// The help's name.
    pub const fn label(self) -> &'static str {
        match self {
            RefKind::Along => "Along",
            RefKind::AlongParallel => "AlongParallel",
            RefKind::Between => "Between",
            RefKind::From => "From",
            RefKind::PerpFrom => "PerpFrom",
            RefKind::TangentFrom => "TangentFrom",
            RefKind::OnCrv => "OnCrv",
            RefKind::OnSrf => "OnSrf",
            RefKind::OnMesh => "OnMesh",
        }
    }
    /// The help's long and short names, case-insensitive ("AlongParallel (AlongP)",
    /// "PerpendicularFrom (PerpFrom)", "TangentFrom (TanFrom)", "OnCurve (OnCrv)",
    /// "OnSurface (OnSrf)", "OnMesh").
    pub fn parse(name: &str) -> Option<RefKind> {
        let n = name.trim().to_ascii_lowercase();
        Some(match n.as_str() {
            "along" => RefKind::Along,
            "alongparallel" | "alongp" => RefKind::AlongParallel,
            "between" => RefKind::Between,
            "from" => RefKind::From,
            "perpendicularfrom" | "perpfrom" => RefKind::PerpFrom,
            "tangentfrom" | "tanfrom" => RefKind::TangentFrom,
            "oncurve" | "oncrv" => RefKind::OnCrv,
            "onsurface" | "onsrf" => RefKind::OnSrf,
            "onmesh" => RefKind::OnMesh,
            _ => return None,
        })
    }
}

/// What the reference wants next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Need {
    /// A free (snappable) point.
    Point,
    /// A curve to be clicked.
    Curve,
    /// A point on the chosen curve.
    OnCurve,
    /// A surface face to be clicked (OnSrf); the host keeps the face.
    Surface,
    /// A mesh to be clicked (OnMesh); the host keeps the mesh.
    Mesh,
    /// Nothing more: the command's next pick is constrained ([`RefSnap::constrain`]).
    Track,
}

/// What a reference pick produced.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Fed {
    /// More reference input is needed.
    More,
    /// Feed this point to the command now (Between); the reference is spent.
    Place(P3),
    /// This is the base point for the command's next pick (From); spent with it.
    Base(P3),
    /// The tracking constraint is set up; the next pick is constrained.
    Tracking,
}

/// One armed reference snap.
#[derive(Clone, Debug, PartialEq)]
pub struct RefSnap {
    kind: RefKind,
    picks: Vec<P3>,
    curve: Option<Curve>,
    /// OnSrf / OnMesh: the host has the chosen object.
    object: bool,
    /// The tracking line: origin and unit direction.
    line: Option<(P3, P3)>,
    /// The CPlane normal (PerpFrom's perpendicular lies in the CPlane).
    normal: P3,
}

fn unit(v: P3) -> Option<P3> {
    let n = norm(v);
    (n > 1e-12 && n.is_finite()).then(|| scale(v, 1.0 / n))
}

impl RefSnap {
    pub fn new(kind: RefKind, cplane_normal: P3) -> RefSnap {
        RefSnap {
            kind,
            picks: Vec::new(),
            curve: None,
            object: false,
            line: None,
            normal: cplane_normal,
        }
    }
    pub fn kind(&self) -> RefKind {
        self.kind
    }
    pub fn need(&self) -> Need {
        let n = self.picks.len();
        match self.kind {
            RefKind::Between | RefKind::Along if n < 2 => Need::Point,
            RefKind::AlongParallel if n < 3 => Need::Point,
            RefKind::From if n < 1 => Need::Point,
            RefKind::PerpFrom | RefKind::TangentFrom | RefKind::OnCrv if self.curve.is_none() => {
                Need::Curve
            }
            RefKind::PerpFrom | RefKind::TangentFrom if self.line.is_none() => Need::OnCurve,
            RefKind::OnSrf if !self.object => Need::Surface,
            RefKind::OnMesh if !self.object => Need::Mesh,
            _ => Need::Track,
        }
    }
    /// The prompt while the reference takes its own input (OURS wording, after the
    /// help's steps); None once it is tracking.
    pub fn prompt(&self) -> Option<&'static str> {
        let n = self.picks.len();
        Some(match (self.kind, self.need()) {
            (_, Need::Track) => return None,
            (RefKind::Between, _) if n == 0 => "First point for Between",
            (RefKind::Between, _) => "Second point for Between",
            (RefKind::From, _) => "Base point",
            (RefKind::Along, _) if n == 0 => "Start of tracking line",
            (RefKind::Along, _) => "End of tracking line",
            (RefKind::AlongParallel, _) if n == 0 => "Start of base line",
            (RefKind::AlongParallel, _) if n == 1 => "End of base line",
            (RefKind::AlongParallel, _) => "Start of parallel tracking line",
            (RefKind::OnCrv, _) => "Select curve for OnCrv",
            (RefKind::OnSrf, _) => "Select surface for OnSrf",
            (RefKind::OnMesh, _) => "Select mesh for OnMesh",
            (_, Need::Curve) => "Select curve",
            (RefKind::PerpFrom, _) => "Point on curve to track perpendicular from",
            (_, _) => "Point on curve to track tangent from",
        })
    }
    /// A reference point (at [`Need::Point`] or [`Need::OnCurve`]). Coincident points
    /// that cannot define a line are refused (`Err`) and the step repeats.
    pub fn feed_point(&mut self, p: P3) -> Result<Fed, &'static str> {
        if !p.iter().all(|v| v.is_finite()) {
            return Err("Point is not finite");
        }
        match self.need() {
            Need::Point => {}
            Need::OnCurve => return self.feed_on_curve(p),
            _ => return Err("No point is needed"),
        }
        if matches!(self.kind, RefKind::Along | RefKind::AlongParallel) && self.picks.len() == 1 {
            let d = sub(p, self.picks[0]);
            if unit(d).is_none() {
                return Err("The two points are the same");
            }
        }
        self.picks.push(p);
        Ok(match (self.kind, self.picks.len()) {
            (RefKind::Between, 2) => {
                let [a, b] = [self.picks[0], self.picks[1]];
                Fed::Place(scale(add(a, b), 0.5))
            }
            (RefKind::From, 1) => Fed::Base(p),
            (RefKind::Along, 2) => {
                let d = unit(sub(self.picks[1], self.picks[0])).expect("checked");
                self.line = Some((self.picks[0], d));
                Fed::Tracking
            }
            (RefKind::AlongParallel, 3) => {
                let d = unit(sub(self.picks[1], self.picks[0])).expect("checked");
                self.line = Some((self.picks[2], d));
                Fed::Tracking
            }
            _ => Fed::More,
        })
    }
    /// The curve picked at [`Need::Curve`].
    pub fn set_curve(&mut self, c: Curve) -> Fed {
        self.curve = Some(c);
        if self.kind == RefKind::OnCrv {
            Fed::Tracking
        } else {
            Fed::More
        }
    }
    /// The surface face (OnSrf) or mesh (OnMesh) was chosen; the host constrains the
    /// next pick to it (an exact ray hit; a miss cannot be picked).
    pub fn set_object(&mut self) -> Fed {
        if matches!(self.kind, RefKind::OnSrf | RefKind::OnMesh) {
            self.object = true;
            Fed::Tracking
        } else {
            Fed::More
        }
    }
    pub fn curve(&self) -> Option<&Curve> {
        self.curve.as_ref()
    }
    fn feed_on_curve(&mut self, p: P3) -> Result<Fed, &'static str> {
        let c = self.curve.as_ref().ok_or("No curve")?;
        let t = closest_t(c, p);
        let on = c.point_at(t);
        let tan = unit(c.tangent_at(t)).ok_or("The curve has no tangent there")?;
        let dir = if self.kind == RefKind::TangentFrom {
            tan
        } else {
            unit(cross(self.normal, tan)).ok_or("The curve is perpendicular to the CPlane")?
        };
        self.picks.push(on);
        self.line = Some((on, dir));
        Ok(Fed::Tracking)
    }
    /// The tracking line (origin, unit direction), once set.
    pub fn line(&self) -> Option<(P3, P3)> {
        self.line
    }
    /// The constrained location for a cursor ray `o + s d`: on the tracking line, the
    /// line point nearest the ray; on OnCrv, the curve point nearest the cursor on
    /// screen (`project`, `mouse`). `snapped` is an object snap under the cursor: on a
    /// tracking line it is projected onto the line (OURS), so the marker never leaves it.
    pub fn constrain(
        &self,
        ray: (P3, P3),
        snapped: Option<P3>,
        project: &dyn Fn(P3) -> Option<[f64; 2]>,
        mouse: [f64; 2],
    ) -> Option<P3> {
        if matches!(self.kind, RefKind::OnSrf | RefKind::OnMesh) {
            return None;
        }
        if self.need() == Need::OnCurve || self.kind == RefKind::OnCrv {
            return self
                .curve
                .as_ref()?
                .near_screen(project, mouse)
                .map(|(p, _)| p);
        }
        let (lo, ld) = self.line?;
        if let Some(s) = snapped {
            return Some(add(lo, scale(ld, dot(sub(s, lo), ld))));
        }
        ray_line(ray.0, ray.1, lo, ld)
    }
}

/// The parameter of the exact curve point nearest `p` (pure_core `nearest::search`).
fn closest_t(c: &Curve, p: P3) -> f64 {
    narwhal_pure_core::nearest::search(&c.eval(), p, c.is_closed()).t
}

/// The point on the line `lo + t ld` nearest the ray `o + s d` (None when parallel).
pub fn ray_line(o: P3, d: P3, lo: P3, ld: P3) -> Option<P3> {
    let w = sub(o, lo);
    let (a, b, c) = (dot(d, d), dot(d, ld), dot(ld, ld));
    let (dd, e) = (dot(d, w), dot(ld, w));
    let den = a * c - b * b;
    if !(den.abs() > 1e-12 * a * c) {
        return None;
    }
    let t = (a * e - b * dd) / den;
    Some(add(lo, scale(ld, t)))
}
