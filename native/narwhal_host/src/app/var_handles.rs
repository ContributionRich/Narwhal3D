// SPDX-License-Identifier: GPL-3.0-or-later
//! The handle step of VariableFilletSrf / VariableChamferSrf / VariableOffsetSrf (B38.36):
//! once the surfaces are picked, handles appear and each can be picked, dragged or typed
//! before Enter builds the result exactly (`var_srf`). Pure state and maths; the wiring is
//! in `shape_cmds` / `srf_fillet`.
//!
//! MEASURED (help variablefilletsrf.htm / variablechamfersrf.htm): "Handles will appear on
//! surface edges"; "Press Enter to use the default radii"; "Select a handle to edit";
//! options AddHandle, CopyHandle ("a new handle using the distance from the selected
//! handle"), RemoveHandle ("Visible only when at least one handle has been added"),
//! SetAll, LinkHandles ("Editing a single handle updates all handles"); "Only added
//! handles can be removed"; "The default handles at the ends of each open edge segment
//! cannot be moved or deleted"; added handles have a grip on the edge (moves the handle
//! along it) and a value grip. MEASURED (variableoffsetsrf.htm): Flip "Reverses the
//! direction", SetAll, LinkHandles "the other handles increase or decrease with the same
//! ratio", AddHandle "by picking locations on the surface".
//!
//! OURS (flagged): the handles start evenly spaced from the Radii= / Distances= options;
//! LinkHandles scales the others by the edited handle's ratio for all three commands; the
//! value between handles runs linearly for the chamfer (straight rails between handles);
//! the fillet's value grip sits where the rolling ball touches the first surface
//! (`r / tan(theta/2)` from the edge of two planes); an added handle takes the value
//! interpolated linearly where it is placed.
//!
//! B40 MEASURED (variablefilletsrf.htm "Radius/Distance options"): FromCurve "The radius
//! of the curve at the picked location will be used" -- the exact curvature radius there
//! (`curves1::curvature_radius`; a straight place has none and is refused); FromTwoPoints
//! "Pick two points to show the radius distance" (their distance, shared with FilletEdge's
//! `fillet_two_points`); typed `Radius=` / `Distance=` / `ChamferDistance=` at the value
//! prompt. VariableOffsetSrf AddHandle / CopyHandle "by picking locations on the surface":
//! the handle sits at its (u, v) on the input, and the offset surface passes exactly
//! through it (`var_srf::Field`); an added handle starts at the offset there (OURS) and
//! can be moved, removed, edited. Solid (MEASURED "Makes a closed solid") toggles here
//! and at the surface prompt.
use super::var_srf::EdgeFrame;
use crate::tess::P3;

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add(a: P3, b: P3) -> P3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn mul(a: P3, s: f64) -> P3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn norm(a: P3) -> f64 {
    dot(a, a).sqrt()
}
fn g(v: f64) -> String {
    narwhal_pure_core::coords_message::py_format_g(v)
}

/// The parameter `s` of the point on the line `p + u s` nearest the ray `o + d r`.
fn line_ray(p: P3, u: P3, o: P3, d: P3) -> Option<f64> {
    let (a, b, c) = (dot(u, u), dot(u, d), dot(d, d));
    let w = sub(p, o);
    let den = a * c - b * b;
    if den.abs() <= 1e-12 * a * c {
        return None;
    }
    Some((b * dot(d, w) - c * dot(u, w)) / den)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Handle {
    /// Along the edge, 0 at the end nearer the first pick, 1 at the other (offset: the
    /// corner index).
    pub t: f64,
    pub value: f64,
    /// A default handle: never moved along the edge, never removed.
    pub fixed: bool,
    /// VariableOffsetSrf: where the handle sits on the input surface (unused on an edge).
    pub uv: [f64; 2],
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Geo {
    /// Fillet (`fillet` true) or chamfer of two planar surfaces.
    Edge { e: EdgeFrame, fillet: bool },
    /// Offset of a planar four-cornered surface: corners and normal.
    Corners { q: [P3; 4], n: P3 },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Mode {
    /// "Select handle to edit."
    Pick,
    /// Editing handle `i`'s value (cursor or typed).
    Edit(usize),
    /// Moving added handle `i` along the edge.
    Move(usize),
    /// AddHandle: a point on the edge.
    Add,
    /// CopyHandle: the handle to copy, then (`Some`) where.
    Copy(Option<usize>),
    /// RemoveHandle: the handle to remove.
    Remove,
    /// SetAll: the value for every handle.
    SetAll,
    /// FromTwoPoints for handle `i`: the first point, then (`Some`) the second.
    TwoPoints(usize, Option<P3>),
    /// FromCurve for handle `i`: the curve, picked at a location.
    FromCurve(usize),
}

#[derive(Clone, Debug)]
pub(super) struct Handles {
    pub what: &'static str,
    pub geo: Geo,
    pub items: Vec<Handle>,
    pub link: bool,
    pub flip: bool,
    pub mode: Mode,
    /// VariableOffsetSrf Solid.
    pub solid: bool,
    /// The window point the current grip was pressed at (a release away from it drags).
    pub pressed: Option<(f64, f64)>,
}

/// One grip: the world point, the handle, true for an added handle's edge grip.
pub(super) type Grip = (P3, usize, bool);

/// The live wires and the grips (true: the active one).
pub(super) type Display = (Vec<Vec<P3>>, Vec<(P3, bool)>);

impl Handles {
    /// Handles evenly spaced along the edge from `values` (the ends fixed).
    pub fn edge(what: &'static str, e: EdgeFrame, fillet: bool, values: &[f64]) -> Self {
        let n = values.len().max(2);
        let items = (0..n)
            .map(|i| Handle {
                t: i as f64 / (n - 1) as f64,
                value: values[i.min(values.len() - 1)],
                fixed: i == 0 || i == n - 1,
                uv: [0.0; 2],
            })
            .collect();
        Self {
            what,
            geo: Geo::Edge { e, fillet },
            items,
            link: false,
            flip: false,
            mode: Mode::Pick,
            solid: false,
            pressed: None,
        }
    }

    /// One handle at each corner.
    pub fn corners(q: [P3; 4], n: P3, values: [f64; 4], solid: bool) -> Self {
        const UV: [[f64; 2]; 4] = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
        Self {
            what: "VariableOffsetSrf",
            geo: Geo::Corners { q, n },
            items: (0..4)
                .map(|i| Handle {
                    t: i as f64,
                    value: values[i],
                    fixed: true,
                    uv: UV[i],
                })
                .collect(),
            link: false,
            flip: false,
            mode: Mode::Pick,
            solid,
            pressed: None,
        }
    }

    fn fillet_scale(&self) -> f64 {
        match self.geo {
            // The ball of radius r touches each plane r / tan(theta/2) from the edge.
            Geo::Edge { e, fillet: true } => 1.0 / (e.theta() / 2.0).tan(),
            _ => 1.0,
        }
    }

    /// Where handle `i` sits (on the edge, or the corner).
    pub fn base(&self, i: usize) -> P3 {
        let h = self.items[i];
        match self.geo {
            Geo::Edge { e, .. } => e.at(h.t),
            Geo::Corners { q, .. } => super::var_srf::bilerp(&q, h.uv),
        }
    }

    /// The direction the value is measured in from the base.
    fn dir(&self) -> P3 {
        match self.geo {
            Geo::Edge { e, .. } => e.a,
            Geo::Corners { n, .. } => {
                if self.flip {
                    mul(n, -1.0)
                } else {
                    n
                }
            }
        }
    }

    /// Handle `i`'s value grip for the value `v`.
    pub fn value_point(&self, i: usize, v: f64) -> P3 {
        add(self.base(i), mul(self.dir(), v * self.fillet_scale()))
    }

    /// Every grip: each value grip, then each added handle's edge grip.
    pub fn grips(&self) -> Vec<Grip> {
        let mut out: Vec<Grip> = (0..self.items.len())
            .map(|i| (self.value_point(i, self.items[i].value), i, false))
            .collect();
        for (i, h) in self.items.iter().enumerate() {
            if !h.fixed {
                out.push((self.base(i), i, true));
            }
        }
        out
    }

    /// The value handle `i` takes from the view ray `o + d r` (None: edge-on, or not a
    /// positive radius / distance where one must be).
    pub fn value_from_ray(&self, i: usize, o: P3, d: P3) -> Option<f64> {
        let s = line_ray(self.base(i), self.dir(), o, d)? / self.fillet_scale();
        (matches!(self.geo, Geo::Corners { .. }) || s > 0.0).then_some(s)
    }

    /// The place along the edge nearest the view ray, inside it (None: edge-on).
    pub fn t_from_ray(&self, o: P3, d: P3) -> Option<f64> {
        let Geo::Edge { e, .. } = self.geo else {
            return None;
        };
        Some(line_ray(e.start, sub(e.end, e.start), o, d)?.clamp(0.0, 1.0))
    }

    /// The place along the edge nearest `p`.
    pub fn t_of_point(&self, p: P3) -> Option<f64> {
        let Geo::Edge { e, .. } = self.geo else {
            return None;
        };
        let u = sub(e.end, e.start);
        Some((dot(sub(p, e.start), u) / dot(u, u)).clamp(0.0, 1.0))
    }

    /// The value handle `i` takes from the typed point `p` (its offset along the value
    /// direction from the handle).
    pub fn value_of_point(&self, i: usize, p: P3) -> Option<f64> {
        let s = dot(sub(p, self.base(i)), self.dir()) / self.fillet_scale();
        (matches!(self.geo, Geo::Corners { .. }) || s > 0.0).then_some(s)
    }

    fn positive(&self, v: f64) -> Result<(), String> {
        if !v.is_finite() || (matches!(self.geo, Geo::Edge { .. }) && v <= 0.0) {
            let kind = self.kind();
            return Err(format!(
                "{}: every {kind} must be positive (a zero or negative {kind} is refused)",
                self.what
            ));
        }
        Ok(())
    }

    fn kind(&self) -> &'static str {
        match self.geo {
            Geo::Edge { fillet: true, .. } => "radius",
            _ => "distance",
        }
    }

    /// Handle `i` takes `v`; LinkHandles scales every other handle by the same ratio.
    pub fn set(&mut self, i: usize, v: f64) -> Result<(), String> {
        self.positive(v)?;
        let old = self.items[i].value;
        if self.link && old.abs() > 1e-12 {
            let k = v / old;
            let scaled: Vec<f64> = self.items.iter().map(|h| h.value * k).collect();
            for x in &scaled {
                self.positive(*x)?;
            }
            for (h, x) in self.items.iter_mut().zip(scaled) {
                h.value = x;
            }
        }
        self.items[i].value = v;
        Ok(())
    }

    pub fn set_all(&mut self, v: f64) -> Result<(), String> {
        self.positive(v)?;
        for h in &mut self.items {
            h.value = v;
        }
        Ok(())
    }

    /// The value along the edge at `t`, linear between handles (OURS).
    fn value_at(&self, t: f64) -> f64 {
        let h = &self.items;
        if matches!(self.geo, Geo::Corners { .. }) {
            return 0.0;
        }
        for w in h.windows(2) {
            if t <= w[1].t {
                let f = (t - w[0].t) / (w[1].t - w[0].t);
                return w[0].value + (w[1].value - w[0].value) * f;
            }
        }
        h[h.len() - 1].value
    }

    /// The added handles inside the offset surface: `((u, v), offset)`.
    pub fn inner(&self) -> Vec<([f64; 2], f64)> {
        match self.geo {
            Geo::Corners { .. } => self.items[4..].iter().map(|h| (h.uv, h.value)).collect(),
            Geo::Edge { .. } => Vec::new(),
        }
    }

    /// The offset the surface has now at `uv` (the exact field through every handle).
    fn offset_at(&self, uv: [f64; 2]) -> Option<f64> {
        let c = [0, 1, 2, 3].map(|i| self.items[i].value);
        Some(super::var_srf::Field::new(c, &self.inner())?.at(uv))
    }

    /// `(u, v)` on the input surface of the point `p` (projected on its plane).
    pub fn uv_of_point(&self, p: P3) -> Option<[f64; 2]> {
        let Geo::Corners { q, n } = self.geo else {
            return None;
        };
        super::var_srf::uv_of(&q, n, p)
    }

    /// `(u, v)` where the view ray meets the input surface's plane.
    pub fn uv_from_ray(&self, o: P3, d: P3) -> Option<[f64; 2]> {
        let Geo::Corners { q, n } = self.geo else {
            return None;
        };
        let den = dot(d, n);
        if den.abs() <= 1e-12 * norm(d) * norm(n) {
            return None;
        }
        let r = dot(sub(q[0], o), n) / den;
        self.uv_of_point(add(o, mul(d, r)))
    }

    /// An added offset handle at `uv` with `value`.
    fn insert_uv(&mut self, uv: [f64; 2], value: f64) -> Result<usize, String> {
        let inside = |x: f64| x > 1e-6 && x < 1.0 - 1e-6;
        if !(inside(uv[0]) && inside(uv[1])) {
            return Err(format!(
                "{}: pick a place inside the surface (the corners already have handles)",
                self.what
            ));
        }
        if self
            .items
            .iter()
            .any(|h| (h.uv[0] - uv[0]).abs() <= 1e-6 && (h.uv[1] - uv[1]).abs() <= 1e-6)
        {
            return Err(format!(
                "{}: a handle is already there -- pick another place on the surface",
                self.what
            ));
        }
        self.items.push(Handle {
            t: 0.0,
            value,
            fixed: false,
            uv,
        });
        if self.offset_at(uv).is_none() {
            self.items.pop();
            return Err(format!(
                "{}: that is too close to another handle's row -- pick another place",
                self.what
            ));
        }
        Ok(self.items.len() - 1)
    }

    fn insert(&mut self, t: f64, value: f64) -> Result<usize, String> {
        if matches!(self.geo, Geo::Corners { .. }) {
            return Err(format!("{}: pick a place on the surface", self.what));
        }
        if t <= 1e-6 || t >= 1.0 - 1e-6 || self.items.iter().any(|h| (h.t - t).abs() <= 1e-6) {
            return Err(format!(
                "{}: a handle is already there -- pick another place along the edge",
                self.what
            ));
        }
        let at = self
            .items
            .iter()
            .position(|h| h.t > t)
            .unwrap_or(self.items.len());
        self.items.insert(
            at,
            Handle {
                t,
                value,
                fixed: false,
                uv: [0.0; 2],
            },
        );
        Ok(at)
    }

    /// AddHandle at `uv` on the offset's input, with the offset there now.
    pub fn add_uv(&mut self, uv: [f64; 2]) -> Result<usize, String> {
        let v = self
            .offset_at(uv)
            .ok_or(format!("{}: no offset there", self.what))?;
        self.insert_uv(uv, v)
    }

    /// CopyHandle on the offset: handle `i`'s value at `uv`.
    pub fn copy_uv(&mut self, i: usize, uv: [f64; 2]) -> Result<usize, String> {
        let v = self.items[i].value;
        self.insert_uv(uv, v)
    }

    /// An added offset handle moved to `uv`.
    pub fn move_uv(&mut self, i: usize, uv: [f64; 2]) -> Result<usize, String> {
        if self.items[i].fixed {
            return Err(format!("{}: the corner handles cannot be moved", self.what));
        }
        let h = self.items.remove(i);
        match self.insert_uv(uv, h.value) {
            Ok(k) => Ok(k),
            Err(e) => {
                self.items.insert(i, h);
                Err(e)
            }
        }
    }

    /// FromTwoPoints: one point; the second sets handle `i` to their distance.
    pub fn two_point(&mut self, p: P3) -> Result<(), String> {
        let Mode::TwoPoints(i, first) = self.mode else {
            return Ok(());
        };
        let Some(a) = first else {
            self.mode = Mode::TwoPoints(i, Some(p));
            return Ok(());
        };
        let d = super::fillet_two_points::two_point_distance(a, p).ok_or(format!(
            "{}: FromTwoPoints: the two points are the same; pick another",
            self.what
        ))?;
        self.mode = Mode::Pick;
        self.set(i, d)
    }

    /// AddHandle at `t`, with the value there.
    pub fn add(&mut self, t: f64) -> Result<usize, String> {
        let v = self.value_at(t);
        self.insert(t, v)
    }

    /// CopyHandle: handle `i`'s value at `t`.
    pub fn copy(&mut self, i: usize, t: f64) -> Result<usize, String> {
        let v = self.items[i].value;
        self.insert(t, v)
    }

    pub fn remove(&mut self, i: usize) -> Result<(), String> {
        if self.items[i].fixed {
            return Err(format!("{}: only added handles can be removed", self.what));
        }
        self.items.remove(i);
        Ok(())
    }

    /// An added handle moved along the edge to `t` (kept between its neighbours' ends).
    pub fn move_to(&mut self, i: usize, t: f64) -> Result<usize, String> {
        if self.items[i].fixed {
            return Err(format!(
                "{}: the default handles at the ends of the edge cannot be moved",
                self.what
            ));
        }
        let h = self.items.remove(i);
        match self.insert(t, h.value) {
            Ok(k) => Ok(k),
            Err(e) => {
                self.items.insert(i, h);
                Err(e)
            }
        }
    }

    pub fn added(&self) -> bool {
        self.items.iter().any(|h| !h.fixed)
    }

    /// `(t, value)` of every handle, for the exact build.
    pub fn pairs(&self) -> Vec<(f64, f64)> {
        self.items.iter().map(|h| (h.t, h.value)).collect()
    }

    pub fn values(&self) -> Vec<f64> {
        self.items.iter().map(|h| h.value).collect()
    }

    /// The handle step's prompt.
    pub fn prompt(&self) -> String {
        let kind = self.kind();
        let kind_cap = if kind == "radius" {
            "Radius"
        } else {
            "Distance"
        };
        let yn = |b: bool| if b { "Yes" } else { "No" };
        let corners = matches!(self.geo, Geo::Corners { .. });
        match self.mode {
            Mode::Pick => {
                let mut o = String::from("AddHandle  CopyHandle  ");
                if self.added() {
                    o.push_str("RemoveHandle  ");
                }
                o.push_str(&format!("SetAll  LinkHandles={}", yn(self.link)));
                if matches!(self.geo, Geo::Corners { .. }) {
                    o.push_str(&format!(
                        "  Flip={}  Solid={}",
                        yn(self.flip),
                        yn(self.solid)
                    ));
                }
                format!("Select handle to edit. Press Enter when done ( {o} ):")
            }
            Mode::Edit(i) => format!(
                "New {kind} <{}> ( FromCurve  FromTwoPoints ):",
                g(self.items[i].value)
            ),
            Mode::TwoPoints(_, None) => format!("First point of {kind}:"),
            Mode::TwoPoints(_, Some(_)) => format!("Second point of {kind}:"),
            Mode::FromCurve(_) => format!("Select curve for the {kind} at the picked location:"),
            Mode::Move(_) if corners => "New handle location on the surface:".into(),
            Mode::Add if corners => "Point on the surface for the new handle:".into(),
            Mode::Copy(Some(_)) if corners => "Point on the surface for the copied handle:".into(),
            Mode::Move(_) => "New handle location along the edge:".into(),
            Mode::Add => "Point on the edge for the new handle:".into(),
            Mode::Copy(None) => "Select handle to copy:".into(),
            Mode::Copy(Some(_)) => "Point on the edge for the copied handle:".into(),
            Mode::Remove => "Select handle to remove:".into(),
            Mode::SetAll => format!("{kind_cap} for all handles <{}>:", g(self.items[0].value)),
        }
    }

    /// One typed word at the handle step. `Ok(true)`: Enter at the pick prompt (build).
    pub fn word(&mut self, word: &str) -> Result<bool, String> {
        let what = self.what;
        let (key, val) = match word.split_once('=') {
            Some((k, v)) => (k.trim(), Some(v.trim())),
            None => (word, None),
        };
        let num = word.parse::<f64>().ok().filter(|v| v.is_finite());
        match self.mode {
            Mode::Pick => {}
            Mode::Edit(i) => {
                self.mode = Mode::Pick;
                let typed = val.and_then(|v| v.parse::<f64>().ok());
                match (word, num, key.to_ascii_lowercase().as_str()) {
                    ("", _, _) => return Ok(false),
                    (_, Some(v), _) => return self.set(i, v).map(|_| false),
                    (_, _, "fromtwopoints") => {
                        self.mode = Mode::TwoPoints(i, None);
                        return Ok(false);
                    }
                    (_, _, "fromcurve") => {
                        self.mode = Mode::FromCurve(i);
                        return Ok(false);
                    }
                    // MEASURED "The Radius and Distance options appear ... when you drag".
                    (_, _, "radius" | "distance" | "chamferdistance") if typed.is_some() => {
                        return self.set(i, typed.unwrap_or_default()).map(|_| false)
                    }
                    _ => return Err(format!("{what}: type a {} or press Enter", self.kind())),
                }
            }
            Mode::SetAll => {
                self.mode = Mode::Pick;
                return match num {
                    Some(v) => self.set_all(v).map(|_| false),
                    None if word.is_empty() => Ok(false),
                    None => Err(format!("{what}: SetAll: type a number")),
                };
            }
            _ => {
                if word.is_empty() {
                    self.mode = Mode::Pick;
                    return Ok(false);
                }
                return Err(format!(
                    "{what}: pick on the edge or a handle, or press Enter"
                ));
            }
        }
        if word.is_empty() {
            return Ok(true);
        }
        let corners = matches!(self.geo, Geo::Corners { .. });
        match key.to_ascii_lowercase().as_str() {
            "solid" if corners => {
                self.solid = super::var_srf::yes_no(what, "Solid", val, self.solid)?
            }
            "sidetangency" if corners => {
                return Err(format!("{what}: SideTangency is not implemented yet"))
            }
            "addhandle" | "addpoint" => self.mode = Mode::Add,
            "copyhandle" => self.mode = Mode::Copy(None),
            "removehandle" if self.added() => self.mode = Mode::Remove,
            "removehandle" => {
                return Err(format!(
                    "{what}: RemoveHandle: only added handles can be removed, and none has \
                     been added"
                ))
            }
            "setall" => match val.map(|v| v.parse::<f64>()) {
                Some(Ok(v)) => self.set_all(v)?,
                Some(Err(_)) => return Err(format!("{what}: SetAll: type a number")),
                None => self.mode = Mode::SetAll,
            },
            "linkhandles" => {
                self.link = match val.map(str::to_ascii_lowercase).as_deref() {
                    None => !self.link,
                    Some("yes" | "y") => true,
                    Some("no" | "n") => false,
                    Some(o) => return Err(format!("{what}: LinkHandles={o}: type Yes or No")),
                }
            }
            "flip" if corners => self.flip = !self.flip,
            _ => return Err(format!("{what}: {word}: not implemented yet")),
        }
        Ok(false)
    }

    /// A grip (or, for Add / Copy / Move, a place on the edge `t`) picked at the step.
    /// `grip`: the grip hit, if any.
    /// `uv`: the place on the offset's input surface, if any.
    pub fn picked(
        &mut self,
        grip: Option<(usize, bool)>,
        t: Option<f64>,
        uv: Option<[f64; 2]>,
    ) -> Result<(), String> {
        let what = self.what;
        let miss = || Err(format!("{what}: no handle there"));
        match self.mode {
            Mode::Pick => match grip {
                Some((i, true)) => self.mode = Mode::Move(i),
                Some((i, false)) => self.mode = Mode::Edit(i),
                None => return miss(),
            },
            Mode::Remove => {
                self.mode = Mode::Pick;
                match grip {
                    Some((i, _)) => self.remove(i)?,
                    None => return miss(),
                }
            }
            Mode::Copy(None) => match grip {
                Some((i, _)) => self.mode = Mode::Copy(Some(i)),
                None => return miss(),
            },
            Mode::Copy(Some(_)) | Mode::Add | Mode::Move(_)
                if matches!(self.geo, Geo::Corners { .. }) =>
            {
                let Some(uv) = uv else {
                    return Err(format!("{what}: pick a place on the surface"));
                };
                let mode = self.mode;
                self.mode = Mode::Pick;
                match mode {
                    Mode::Move(i) => self.move_uv(i, uv).map(|_| ())?,
                    Mode::Copy(Some(i)) => self.copy_uv(i, uv).map(|_| ())?,
                    _ => self.add_uv(uv).map(|_| ())?,
                }
            }
            Mode::Copy(Some(_)) | Mode::Add | Mode::Move(_) => {
                let Some(t) = t else {
                    return Err(format!("{what}: pick a place along the edge"));
                };
                let mode = self.mode;
                self.mode = Mode::Pick;
                match mode {
                    Mode::Move(i) => self.move_to(i, t).map(|_| ())?,
                    Mode::Copy(Some(i)) => self.copy(i, t).map(|_| ())?,
                    _ => self.add(t).map(|_| ())?,
                }
            }
            Mode::Edit(_) | Mode::SetAll | Mode::TwoPoints(..) | Mode::FromCurve(_) => {}
        }
        Ok(())
    }

    /// The live state with the cursor's value or place applied (display only).
    pub fn live(&self, value: Option<f64>, t: Option<f64>) -> Handles {
        let mut h = self.clone();
        match (self.mode, value, t) {
            (Mode::Edit(i), Some(v), _) => {
                let _ = h.set(i, v);
            }
            (Mode::Move(i), _, Some(t)) => {
                let _ = h.move_to(i, t);
            }
            _ => {}
        }
        h
    }

    /// The preview wires (display only, never document geometry): the rails through the
    /// handles on both surfaces and each handle's section (fillet: the ball's arc;
    /// chamfer: the straight rung), or the offset surface's boundary and each corner's
    /// stem.
    pub fn preview(&self) -> Vec<Vec<P3>> {
        match self.geo {
            Geo::Edge { e, fillet } => {
                let k = self.fillet_scale();
                let on = |dir: P3| -> Vec<P3> {
                    self.items
                        .iter()
                        .map(|h| add(e.at(h.t), mul(dir, h.value * k)))
                        .collect()
                };
                let (ra, rb) = (on(e.a), on(e.b));
                let mut out = vec![ra.clone(), rb.clone()];
                for (i, h) in self.items.iter().enumerate() {
                    if !fillet {
                        out.push(vec![ra[i], rb[i]]);
                        continue;
                    }
                    // The ball's centre is on the bisector, r / sin(theta/2) from the edge.
                    let half = e.theta() / 2.0;
                    let bis = mul(add(e.a, e.b), 1.0 / norm(add(e.a, e.b)));
                    let c = add(e.at(h.t), mul(bis, h.value / half.sin()));
                    let (u, w) = (sub(ra[i], c), sub(rb[i], c));
                    let ang = (dot(u, w) / (norm(u) * norm(w))).clamp(-1.0, 1.0).acos();
                    let arc = (0..=16)
                        .map(|s| {
                            // slerp between the two contact directions
                            let f = s as f64 / 16.0;
                            let (sa, sb) = (((1.0 - f) * ang).sin(), (f * ang).sin());
                            let den = ang.sin().max(1e-12);
                            add(c, add(mul(u, sa / den), mul(w, sb / den)))
                        })
                        .collect();
                    out.push(arc);
                }
                out
            }
            Geo::Corners { q, .. } => {
                let o: Vec<P3> = (0..4)
                    .map(|i| self.value_point(i, self.items[i].value))
                    .collect();
                let mut out = vec![vec![o[0], o[1], o[2], o[3], o[0]]];
                for i in 0..self.items.len() {
                    let v = self.value_point(i, self.items[i].value);
                    out.push(vec![if i < 4 { q[i] } else { self.base(i) }, v]);
                }
                out
            }
        }
    }
}

impl super::App {
    fn vh_redraw() -> super::Changed {
        super::Changed {
            redraw: true,
            ..Default::default()
        }
    }

    fn vh_update(&mut self, h: Handles, err: Result<(), String>) -> super::Changed {
        if let Err(e) = err {
            self.hud.cmd.message(e);
        }
        self.shapec_var_handles_set(Some(h));
        self.shapec_reask_quiet()
    }

    /// A typed line at the handle step: options, a value, a point, or Enter.
    pub(super) fn var_handles_word(&mut self, word: &str) -> super::Changed {
        let Some(mut h) = self.shapec_var_handles().cloned() else {
            return Self::vh_redraw();
        };
        if let Some(p) = super::round_hole::typed_point(word) {
            let r = self.vh_point(&mut h, p);
            return self.vh_update(h, r);
        }
        match h.word(word) {
            Ok(true) => {
                self.shapec_var_handles_set(None);
                self.var_srf_build(h)
            }
            Ok(false) => self.vh_update(h, Ok(())),
            Err(e) => self.vh_update(h, Err(e)),
        }
    }

    /// A typed point: the grip there (pick / remove / copy), the place on the edge (add /
    /// copy / move), or the value it gives the handle being edited.
    fn vh_point(&self, h: &mut Handles, p: P3) -> Result<(), String> {
        match h.mode {
            Mode::TwoPoints(..) => return h.two_point(p),
            Mode::FromCurve(i) => {
                h.mode = Mode::Pick;
                let r = self.vh_curve_radius(h.what, None, p)?;
                return h.set(i, r);
            }
            _ => {}
        }
        if let Mode::Edit(i) = h.mode {
            h.mode = Mode::Pick;
            let v = h.value_of_point(i, p).ok_or(format!(
                "{}: that point gives no positive {}",
                h.what,
                h.kind()
            ))?;
            return h.set(i, v);
        }
        let tol = crate::commands::DOCUMENT_TOLERANCE;
        let grip = h
            .grips()
            .into_iter()
            .filter(|(q, _, _)| norm(sub(*q, p)) <= tol)
            .min_by(|a, b| norm(sub(a.0, p)).total_cmp(&norm(sub(b.0, p))))
            .map(|(_, i, e)| (i, e));
        let t = h.t_of_point(p);
        let uv = h.uv_of_point(p);
        h.picked(grip, t, uv)
    }

    /// FromCurve: the exact curvature radius of the curve (`only`, or the nearest curve
    /// within the document tolerance) at its point nearest `p`.
    fn vh_curve_radius(&self, what: &str, only: Option<usize>, p: P3) -> Result<f64, String> {
        let tol = crate::commands::DOCUMENT_TOLERANCE;
        let best = self
            .scene
            .doc
            .objects
            .iter()
            .enumerate()
            .filter(|(k, _)| only.is_none_or(|o| o == *k))
            .filter_map(|(_, o)| match &o.geometry {
                crate::document::Geometry::Curve(c) => {
                    super::curves1::radius_near(c, p).map(|(d, r)| (d, r))
                }
                _ => None,
            })
            .min_by(|a, b| a.0.total_cmp(&b.0));
        match best {
            Some((d, r)) if only.is_some() || d <= tol => {
                if r.is_finite() {
                    Ok(r)
                } else {
                    Err(format!(
                        "{what}: FromCurve: the curve is straight there (no radius)"
                    ))
                }
            }
            _ => Err(format!("{what}: FromCurve: no curve there")),
        }
    }

    /// The grip under window point (x, y), within the object snap radius (OURS).
    fn vh_grip_at(&self, h: &Handles, x: f64, y: f64) -> Option<(usize, bool)> {
        let cam = self
            .scene
            .view_at(x, y)
            .map(|v| &self.scene.views[v].camera)?;
        h.grips()
            .into_iter()
            .filter_map(|(q, i, e)| {
                let (sx, sy) = crate::snap::project(cam, q)?;
                let d = ((sx - x).powi(2) + (sy - y).powi(2)).sqrt();
                (d <= crate::snap::OSNAP_RADIUS_PX).then_some((d, i, e))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, i, e)| (i, e))
    }

    fn vh_ray(&self, x: f64, y: f64) -> Option<(P3, P3)> {
        let cam = self
            .scene
            .view_at(x, y)
            .map(|v| &self.scene.views[v].camera)?;
        Some(cam.ray(x, y))
    }

    /// A click at the handle step: a grip picks it (a press, so a drag can follow); with a
    /// handle being edited or moved, the click sets it where the cursor is.
    pub(super) fn var_handles_click(&mut self, x: f64, y: f64) -> super::Changed {
        let Some(mut h) = self.shapec_var_handles().cloned() else {
            return Self::vh_redraw();
        };
        let ray = self.vh_ray(x, y);
        let r = match (h.mode, ray) {
            (Mode::TwoPoints(..), _) => match self.snapped(x, y) {
                Some(s) => h.two_point(s.point),
                None => Ok(()),
            },
            (Mode::FromCurve(i), _) => {
                h.mode = Mode::Pick;
                let curve = self.pick_object(x, y).map(|k| k as usize).filter(|&k| {
                    matches!(
                        self.scene.doc.objects[k].geometry,
                        crate::document::Geometry::Curve(_)
                    )
                });
                match curve.and_then(|k| Some((k, self.vh_curve_place(k, x, y)?))) {
                    Some((k, p)) => self
                        .vh_curve_radius(h.what, Some(k), p)
                        .and_then(|r| h.set(i, r)),
                    None => Err(format!("{}: FromCurve: no curve there", h.what)),
                }
            }
            (Mode::Edit(i), Some((o, d))) => {
                h.mode = Mode::Pick;
                match h.value_from_ray(i, o, d) {
                    Some(v) => h.set(i, v),
                    None => Err(format!("{}: that gives no positive {}", h.what, h.kind())),
                }
            }
            _ => {
                let grip = self.vh_grip_at(&h, x, y);
                let t = ray.and_then(|(o, d)| h.t_from_ray(o, d));
                let uv = ray.and_then(|(o, d)| h.uv_from_ray(o, d));
                let r = h.picked(grip, t, uv);
                if matches!(h.mode, Mode::Edit(_) | Mode::Move(_)) {
                    h.pressed = Some((x, y));
                }
                r
            }
        };
        self.vh_update(h, r)
    }

    /// The point of curve object `k` nearest window point (x, y) (OURS: the picked
    /// location, sampled on screen; the radius there is then exact).
    fn vh_curve_place(&self, k: usize, x: f64, y: f64) -> Option<P3> {
        let cam = self.view_camera(x, y)?;
        let crate::document::Geometry::Curve(c) = &self.scene.doc.objects[k].geometry else {
            return None;
        };
        super::curves1::curve_samples(c, 1024)
            .into_iter()
            .filter_map(|p| {
                let (sx, sy) = crate::snap::project(cam, p)?;
                Some(((sx - x).hypot(sy - y), p))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, p)| p)
    }

    /// A release after dragging a grip sets it there (press-drag-release); a release where
    /// the grip was pressed leaves it picked, for a second click (click-move-click).
    pub(super) fn var_handles_release(&mut self, x: f64, y: f64) -> Option<super::Changed> {
        let mut h = self.shapec_var_handles().cloned()?;
        let (px, py) = h.pressed.take()?;
        if ((px - x).powi(2) + (py - y).powi(2)).sqrt() <= 4.0 {
            self.shapec_var_handles_set(Some(h));
            return Some(Self::vh_redraw());
        }
        Some(self.var_handles_click(x, y))
    }

    /// The handle step's live display (never document geometry): the preview wires with
    /// the cursor's value applied, and the grips (the edited one active).
    pub(super) fn var_handles_display(&self) -> Option<Display> {
        let h = self.shapec_var_handles()?;
        let ray = self.cursor.and_then(|(x, y)| self.vh_ray(x, y));
        let (value, t) = match (h.mode, ray) {
            (Mode::Edit(i), Some((o, d))) => (h.value_from_ray(i, o, d), None),
            (Mode::Move(_), Some((o, d))) => (None, h.t_from_ray(o, d)),
            _ => (None, None),
        };
        let live = h.live(value, t);
        let active = match h.mode {
            Mode::Edit(i) | Mode::Move(i) | Mode::Copy(Some(i)) => Some(i),
            _ => None,
        };
        let grips = live
            .grips()
            .into_iter()
            .map(|(q, i, _)| (q, Some(i) == active))
            .collect();
        Some((live.preview(), grips))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame() -> EdgeFrame {
        // The floor z=0 and the wall x=0 meet along the y axis, 0..10.
        EdgeFrame {
            start: [0., 0., 0.],
            end: [0., 10., 0.],
            a: [1., 0., 0.],
            b: [0., 0., 1.],
            equal: true,
        }
    }
    fn close(p: P3, q: P3) -> bool {
        norm(sub(p, q)) < 1e-9
    }

    /// The fillet's value grip sits where the ball touches the floor; a ray through a
    /// point 3 from the edge gives radius 3 (right angle: tan 45 = 1); AddHandle at the
    /// middle takes the interpolated value; only it can be moved or removed.
    #[test]
    fn edge_handles_edit_add_move_remove() {
        let mut h = Handles::edge("VariableFilletSrf", frame(), true, &[1., 3.]);
        assert!(close(h.value_point(0, 1.), [1., 0., 0.]));
        assert!(close(h.value_point(1, 3.), [3., 10., 0.]));
        // A Top-view ray straight down through (2.5, 0, *).
        let v = h.value_from_ray(0, [2.5, 0., 50.], [0., 0., -1.]).unwrap();
        assert!((v - 2.5).abs() < 1e-12, "{v}");
        assert!(h.value_from_ray(0, [-2., 0., 50.], [0., 0., -1.]).is_none());
        h.word("AddHandle").unwrap();
        assert_eq!(h.mode, Mode::Add);
        h.picked(None, Some(0.5), None).unwrap();
        assert_eq!(h.items.len(), 3);
        assert_eq!(
            h.items[1],
            Handle {
                t: 0.5,
                value: 2.,
                fixed: false,
                uv: [0.; 2]
            }
        );
        assert!(h.prompt().contains("RemoveHandle"));
        // The ends are fixed.
        assert!(h.move_to(0, 0.3).unwrap_err().contains("cannot be moved"));
        assert!(h.remove(2).unwrap_err().contains("only added"));
        assert_eq!(h.move_to(1, 0.25).unwrap(), 1);
        assert_eq!(h.items[1].t, 0.25);
        h.word("RemoveHandle").unwrap();
        h.picked(Some((1, false)), None, None).unwrap();
        assert_eq!(h.items.len(), 2);
        assert!(!h.prompt().contains("RemoveHandle"));
        assert!(h.word("RemoveHandle").is_err());
    }

    #[test]
    fn link_scales_and_set_all_sets_every_handle() {
        let mut h = Handles::edge("VariableChamferSrf", frame(), false, &[1., 2.]);
        h.set(0, 3.).unwrap();
        assert_eq!(h.values(), vec![3., 2.]);
        h.word("LinkHandles=Yes").unwrap();
        h.set(0, 6.).unwrap();
        assert_eq!(h.values(), vec![6., 4.]);
        h.word("SetAll=1.5").unwrap();
        assert_eq!(h.values(), vec![1.5, 1.5]);
        assert!(h.set(0, -1.).unwrap_err().contains("positive"));
        assert_eq!(h.values(), vec![1.5, 1.5]);
        // Edit by picking the grip, then typing.
        h.picked(Some((1, false)), None, None).unwrap();
        assert!(
            h.prompt().starts_with("New distance <1.5>"),
            "{}",
            h.prompt()
        );
        h.word("4").unwrap();
        assert_eq!(h.mode, Mode::Pick);
        assert_eq!(h.values(), vec![4., 4.]);
        assert!(h.word("").unwrap(), "Enter at the pick prompt builds");
        // The live preview follows a value without changing the handles.
        h.mode = Mode::Edit(0);
        let l = h.live(Some(2.), None);
        assert_eq!(l.values(), vec![2., 2.]);
        assert_eq!(h.values(), vec![4., 4.]);
        assert!(close(l.preview()[0][0], [2., 0., 0.]));
    }

    #[test]
    fn offset_corner_handles_flip_and_added_handles_inside() {
        let q = [[0., 0., 0.], [10., 0., 0.], [10., 10., 0.], [0., 10., 0.]];
        let mut h = Handles::corners(q, [0., 0., 1.], [1., 1., 2., 2.], false);
        assert!(close(h.value_point(2, 2.), [10., 10., 2.]));
        h.word("Flip").unwrap();
        assert!(close(h.value_point(2, 2.), [10., 10., -2.]));
        assert!(h.prompt().contains("Flip=Yes  Solid=No"), "{}", h.prompt());
        h.word("Flip").unwrap();
        // A Front-view ray at height 3 sets the corner 3 along the normal.
        let v = h.value_from_ray(0, [0., -50., 3.], [0., 1., 0.]).unwrap();
        assert!((v - 3.).abs() < 1e-12, "{v}");
        // AddHandle on the surface (B40): a ray down through (5, 2.5) is (0.5, 0.25).
        let uv = h.uv_from_ray([5., 2.5, 40.], [0., 0., -1.]).unwrap();
        assert!(
            (uv[0] - 0.5).abs() < 1e-12 && (uv[1] - 0.25).abs() < 1e-12,
            "{uv:?}"
        );
        h.word("AddHandle").unwrap();
        assert_eq!(h.mode, Mode::Add);
        assert!(
            h.prompt().starts_with("Point on the surface"),
            "{}",
            h.prompt()
        );
        h.picked(None, None, Some(uv)).unwrap();
        assert_eq!(h.items.len(), 5);
        // It starts at the offset there: the bilinear blend 1.25.
        assert!(
            (h.items[4].value - 1.25).abs() < 1e-12,
            "{}",
            h.items[4].value
        );
        assert!(close(h.base(4), [5., 2.5, 0.]));
        assert!(close(h.value_point(4, 1.25), [5., 2.5, 1.25]));
        h.set(4, 4.).unwrap();
        assert_eq!(h.inner(), vec![([0.5, 0.25], 4.)]);
        // A corner already has a handle; the edge is not inside.
        assert!(h.add_uv([0., 0.5]).unwrap_err().contains("inside"));
        assert!(h
            .move_uv(0, [0.5, 0.5])
            .unwrap_err()
            .contains("cannot be moved"));
        assert_eq!(h.move_uv(4, [0.5, 0.5]).unwrap(), 4);
        assert!(close(h.base(4), [5., 5., 0.]));
        h.word("CopyHandle").unwrap();
        h.picked(Some((4, false)), None, None).unwrap();
        h.picked(None, None, Some([0.25, 0.75])).unwrap();
        assert_eq!(h.items[5].value, 4.);
        h.word("RemoveHandle").unwrap();
        h.picked(Some((5, false)), None, None).unwrap();
        assert_eq!(h.items.len(), 5);
        h.word("Solid=Yes").unwrap();
        assert!(h.solid);
        assert!(h
            .word("SideTangency")
            .unwrap_err()
            .contains("not implemented yet"));
    }

    /// FromTwoPoints: the distance of two points; FromCurve waits for a curve; a typed
    /// Radius= / ChamferDistance= at the value prompt sets the handle.
    #[test]
    fn value_from_two_points_and_the_measured_option_names() {
        let mut h = Handles::edge("VariableFilletSrf", frame(), true, &[1., 3.]);
        h.picked(Some((0, false)), None, None).unwrap();
        assert!(h.prompt().contains("FromTwoPoints"), "{}", h.prompt());
        h.word("FromTwoPoints").unwrap();
        assert_eq!(h.prompt(), "First point of radius:");
        h.two_point([1., 1., 1.]).unwrap();
        assert_eq!(h.prompt(), "Second point of radius:");
        assert!(h.two_point([1., 1., 1.]).unwrap_err().contains("same"));
        h.two_point([1., 4., 5.]).unwrap();
        assert_eq!(h.mode, Mode::Pick);
        assert_eq!(h.values(), vec![5., 3.]);
        h.picked(Some((1, false)), None, None).unwrap();
        h.word("Radius=2.5").unwrap();
        assert_eq!(h.values(), vec![5., 2.5]);
        h.picked(Some((1, false)), None, None).unwrap();
        h.word("FromCurve").unwrap();
        assert_eq!(h.mode, Mode::FromCurve(1));
        let mut c = Handles::edge("VariableChamferSrf", frame(), false, &[1., 2.]);
        c.picked(Some((0, false)), None, None).unwrap();
        c.word("ChamferDistance=0.75").unwrap();
        assert_eq!(c.values(), vec![0.75, 2.]);
    }
}
