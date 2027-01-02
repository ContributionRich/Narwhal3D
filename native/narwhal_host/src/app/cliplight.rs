// SPDX-License-Identifier: GPL-3.0-or-later
//! Clipping plane and light commands (#1772-#1774, #1777, #1803-#1807): ClippingPlane,
//! DisableClippingPlane, SelClippingPlane, SelLight, PointLight, DirectionalLight,
//! Spotlight, SetViewToSpotlight and SetSpotlightToView, and the two lights with an extent
//! (#99): LinearLight and RectangularLight. The objects are host_document's
//! (`special`); the stepped ones run inside `step_cmds` (its `Ask::Special` and
//! `Ask::Light` steps). Every run that changes the document is ONE Undo record; Esc or a
//! run that changes nothing records none. Selection and the camera are not Undo steps.
//!
//! MEASURED (help: commands/clippingplane): "Pick two points for the opposite corners of a
//! rectangle"; the clipping plane "visibly clips away geometry in specified viewports"; its
//! direction indicator points to the visible side. MEASURED openNURBS: the side the plane
//! normal points to is clipped. MEASURED (help: setviewtospotlight): the camera goes to the
//! spotlight's location and its target to the light's target (the centre of the cone's
//! base); (help: setspotlighttoview) the light point and target become the camera point and
//! target, and NewSpotlight makes a new light instead.
//!
//! DERIVED (help: commands/clippingplane, Vertical "Draws the rectangle perpendicular to
//! the construction plane"): the Default and Center rectangles lie in the active CPlane,
//! so the plane's normal is the CPlane Z; with the clipped side the normal's side, a plane
//! drawn in Front clips what is in front of it. MEASURED (help: commands/lights,
//! DirectionalLight Steps): the target ("a location at which to aim") is picked first,
//! then the light's location. MEASURED (help: commands/clippingplane): 3Point,
//! EdgeMidpoint, Vertical and Center draw the rectangle as the Rectangle command's options
//! do (see `ClipMode`). AroundCurve "Draws a rectangle perpendicular to a curve. Select a
//! curve and pick the center of the rectangle on the curve"; CustomDepth "Clips objects
//! beyond the depth point", Depth "The thickness of the visible portion" (saved in
//! openNURBS ON_ClippingPlane Depth / DepthEnabled).
//!
//! MEASURED (help: commands/lights): LinearLight picks the start and the end of the light,
//! RectangularLight its start point, length and width, and its `Target` "Aims the light at
//! the specified location"; "In a rendered (openGL) viewport" both "are represented by
//! point lights". MEASURED openNURBS ON_Light: the corners of a rectangular light are its
//! location, location + length, location + width and location + length + width.
//!
//! OURS (flagged):
//! * `Viewports=` is not in the help's option list: it takes `All` (the default, not
//!   measured), `Active` or view names separated by commas.
//! * A 3Point, EdgeMidpoint or Vertical plane's normal faces the viewer.
//! * AroundCurve: after the centre, a corner gives the size (the rectangle is centred on
//!   the curve, framed as Picture AroundCurve with the CPlane Z as up); its normal is the
//!   curve tangent there, so what lies ahead along the curve is clipped. CustomDepth and
//!   Depth are remembered (off, 1).
//! * The depth point (help: "adjusted interactively by moving this point") drags while the
//!   plane is selected, along its normal from the rectangle's centre; it applies on
//!   release. Objects Clipped is one Properties row whose picker holds the three choices
//!   and the Objects / Layers lists' buttons; Views Clipped is one row whose picker
//!   toggles each pane ("[x]" / "[ ]") and holds Reset Views.
//! * PointLight: a location. Spotlight: the centre of the cone's base, its radius (a point
//!   or a typed number), then the light's location (the cone's apex). New lights are
//!   white, on, at full intensity.
//! * RectangularLight: a typed length runs along the CPlane X; a width is taken square to
//!   the length, a typed one in the CPlane. Without `Target` the light shines square to its
//!   rectangle, away from the viewer; with it, from the rectangle's middle to the target.
//!   `Target` is asked before the corner and holds for one run.
//! * A linear light shines all around: its direction (openNURBS keeps one) is the CPlane
//!   -Z and is not shown.
//! * SetViewToSpotlight makes the active view perspective with the cone filling the
//!   shorter side of the view (half angle = the spot angle).
use super::step_cmds::{Ask, State, Sticky};
use super::{App, Changed};
use crate::tess::P3;
use narwhal_host_document as hd;
use narwhal_host_document::display::{
    ClippingPlane, Light, LIGHT_DIRECTIONAL, LIGHT_LINEAR, LIGHT_POINT, LIGHT_RECTANGULAR,
    LIGHT_SPOT,
};

/// The stepped commands (run in `step_cmds`).
pub(super) const STEPPED: &[&str] = &[
    "ClippingPlane",
    "DisableClippingPlane",
    "PointLight",
    "DirectionalLight",
    "LinearLight",
    "RectangularLight",
    "Spotlight",
    "SetViewToSpotlight",
    "SetSpotlightToView",
    super::edit_light::LOOKING,
    super::edit_light::HIGHLIGHT,
];

/// A running drag of a clipping plane's depth point ([`App::clip_depth_press`]).
#[derive(Clone, Debug)]
pub(super) struct ClipDepthDrag {
    view: usize,
    press: [f64; 2],
    /// The depth under the pointer now.
    depth: f64,
    moved: bool,
    plane: ClippingPlane,
}

/// The Objects row's object pick (a run, not a command: it cannot be typed).
pub(super) const CLIP_OBJECTS: &str = "Objects Clipped";

/// Every command here.
#[cfg(test)]
pub(super) const NAMES: &[&str] = &[
    "ClippingPlane",
    "DisableClippingPlane",
    "SelClippingPlane",
    "SelClippingPlaneInViewport",
    "SelLight",
    "PointLight",
    "DirectionalLight",
    "LinearLight",
    "RectangularLight",
    "Spotlight",
    "SetViewToSpotlight",
    "SetSpotlightToView",
    super::edit_light::LOOKING,
    super::edit_light::HIGHLIGHT,
];

/// The step that asks RectangularLight's target (its picks are the steps 0 to 2).
const TARGET: u8 = 9;

/// ClippingPlane's `Viewports=` option.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) enum Views {
    #[default]
    All,
    Active,
    /// View names (as the panes are titled).
    Named(Vec<String>),
}

impl Views {
    fn word(&self) -> String {
        match self {
            Views::All => "All".into(),
            Views::Active => "Active".into(),
            Views::Named(n) => n.join(","),
        }
    }
}

/// The commands of `edit_light`.
fn edits_light(name: &str) -> bool {
    matches!(
        name,
        super::edit_light::LOOKING | super::edit_light::HIGHLIGHT
    )
}

pub(super) fn first_ask(name: &str) -> Ask {
    match name {
        "SetViewToSpotlight"
        | "SetSpotlightToView"
        | super::edit_light::LOOKING
        | super::edit_light::HIGHLIGHT => Ask::Light,
        _ => Ask::Special(0),
    }
}

pub(super) fn prompt(name: &str, st: &State, s: &Sticky) -> String {
    if edits_light(name) {
        return super::edit_light::prompt(name, &st.ask);
    }
    let k = match st.ask {
        Ask::Special(k) => k,
        Ask::ClipCurve => return "Select a curve".into(),
        _ if name == "SetSpotlightToView" => {
            return "Select a spotlight ( NewSpotlight )".into();
        }
        _ => return "Select a spotlight".into(),
    };
    match (name, k) {
        ("ClippingPlane", k) => {
            match (s.clip_mode, k) {
                (ClipMode::Corners, 0) => format!(
                "First corner of clipping plane ( Viewports={}  3Point  EdgeMidpoint  Vertical  \
                 Center  AroundCurve  CustomDepth={}{} )",
                s.clip_views.word(),
                if s.clip_depth_on { "Yes" } else { "No" },
                if s.clip_depth_on {
                    format!("  Depth={}", narwhal_command_core::text::format_num(s.clip_depth))
                } else {
                    String::new()
                }
            ),
                (ClipMode::Corners, _) => "Other corner".into(),
                (ClipMode::Center, 0) => "Center of clipping plane".into(),
                (ClipMode::Center, _) => "Corner".into(),
                (ClipMode::ThreePoint, 0) => "Corner 1".into(),
                (ClipMode::ThreePoint, 1) => "Corner 2".into(),
                (ClipMode::ThreePoint, _) => "Opposite side".into(),
                (ClipMode::EdgeMidpoint, 0) => "Midpoint of first edge".into(),
                (ClipMode::EdgeMidpoint, 1) => "End of first edge".into(),
                (ClipMode::EdgeMidpoint, _) => "Opposite side".into(),
                (ClipMode::Vertical, 0) => "Start of edge".into(),
                (ClipMode::Vertical, 1) => "End of edge".into(),
                (ClipMode::Vertical, _) => "Height".into(),
                (ClipMode::AroundCurve, 0) => "Center of clipping plane on the curve".into(),
                (ClipMode::AroundCurve, _) => "Corner".into(),
            }
        }
        ("PointLight", _) => "Light location".into(),
        // MEASURED (help: commands/lights, DirectionalLight Steps): "Pick a location at
        // which to aim the directional light", then "Pick a location for the directional
        // light" -- the target first.
        ("DirectionalLight", 0) => "Light target (where it shines to)".into(),
        ("DirectionalLight", _) => "Light location (where the light comes from)".into(),
        ("LinearLight", 0) => "Start of light".into(),
        ("LinearLight", _) => "End of light".into(),
        ("RectangularLight", TARGET) => "Light target (where it shines to)".into(),
        ("RectangularLight", 0) => "Corner of rectangular light ( Target )".into(),
        ("RectangularLight", 1) => "Length".into(),
        ("RectangularLight", _) => "Width".into(),
        ("Spotlight", 0) => "Base of cone".into(),
        ("Spotlight", 1) => "Radius".into(),
        ("Spotlight", _) => "End of cone (the light's location)".into(),
        _ => String::new(),
    }
}

pub(super) fn objects_prompt() -> String {
    "Select clipping planes to disable. Press Enter when done".into()
}

/// A typed option: `Ok(true)` taken.
pub(super) fn option(name: &str, ask: &Ask, word: &str, s: &mut Sticky) -> Result<bool, String> {
    if edits_light(name) {
        return super::edit_light::option(name, word);
    }
    let (key, value) = match word.split_once('=') {
        Some((k, v)) => (k.trim(), Some(v.trim())),
        None => (word.trim(), None),
    };
    match (name, ask) {
        ("ClippingPlane", Ask::Special(0)) => {
            if key.eq_ignore_ascii_case("Viewports") {
                let v = value.ok_or("Viewports: type All, Active or view names")?;
                s.clip_views = if v.eq_ignore_ascii_case("All") {
                    Views::All
                } else if v.eq_ignore_ascii_case("Active") {
                    Views::Active
                } else {
                    Views::Named(v.split(',').map(|n| n.trim().to_string()).collect())
                };
                return Ok(true);
            }
            for (o, m) in [
                ("3Point", ClipMode::ThreePoint),
                ("EdgeMidpoint", ClipMode::EdgeMidpoint),
                ("Vertical", ClipMode::Vertical),
                ("Center", ClipMode::Center),
            ] {
                if key.eq_ignore_ascii_case(o) {
                    s.clip_mode = m;
                    return Ok(true);
                }
            }
            if key.eq_ignore_ascii_case("CustomDepth") {
                s.clip_depth_on = match value {
                    None => !s.clip_depth_on,
                    Some(v) if v.eq_ignore_ascii_case("Yes") => true,
                    Some(v) if v.eq_ignore_ascii_case("No") => false,
                    Some(_) => return Err("ClippingPlane: CustomDepth is Yes or No".into()),
                };
                return Ok(true);
            }
            if key.eq_ignore_ascii_case("Depth") {
                let d = value
                    .and_then(|v| v.parse::<f64>().ok())
                    .filter(|d| d.is_finite() && *d >= 0.0)
                    .ok_or("ClippingPlane: Depth is a distance of 0 or more")?;
                s.clip_depth = d;
                s.clip_depth_on = true;
                return Ok(true);
            }
            Ok(false)
        }
        ("SetSpotlightToView", Ask::Light) if key.eq_ignore_ascii_case("NewSpotlight") => {
            s.new_spot = true;
            Ok(true)
        }
        _ => Ok(false),
    }
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn len(a: P3) -> f64 {
    dot(a, a).sqrt()
}
fn cross(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn unit(a: P3) -> P3 {
    let l = len(a);
    [a[0] / l, a[1] / l, a[2] / l]
}

/// A new light of `style`, white, on, full intensity.
fn new_light(style: u32, location: P3, direction: P3, spot_angle: f64) -> Light {
    Light {
        style,
        on: true,
        location,
        direction,
        length: [0.0; 3],
        width: [0.0; 3],
        spot_angle,
        color: [255; 4],
        intensity: 1.0,
        name: String::new(),
    }
}

/// The width of a rectangular light whose length is `length`: `to` (from its corner) taken
/// square to the length. `None` when nothing is left.
fn square_width(length: P3, to: P3) -> Option<P3> {
    let x = unit(length);
    let t = dot(to, x);
    let w = [0, 1, 2].map(|i| to[i] - x[i] * t);
    (len(w) > 1e-9 * len(to).max(len(length))).then_some(w)
}

/// RectangularLight's light from its corner and sides, aimed at `target` or, without one,
/// square to the rectangle on the side `forward` (the view direction) looks to.
fn rectangular_light(
    corner: P3,
    length: P3,
    width: P3,
    target: Option<P3>,
    cplane: [P3; 4],
    forward: P3,
) -> Result<Light, String> {
    let n = unit(cross(length, width));
    let size = len(length).max(len(width));
    let direction = match target {
        Some(t) => {
            let d = [0, 1, 2].map(|i| t[i] - corner[i] - 0.5 * (length[i] + width[i]));
            if dot(d, n).abs() <= 1e-9 * len(d).max(size) {
                return Err(
                    "the target lies in the plane of the rectangle; pick another width".into(),
                );
            }
            d
        }
        None => {
            // Seen from its edge the rectangle has no far side: the CPlane's -Z side then.
            let ahead = dot(n, forward);
            let ahead = if ahead.abs() > 1e-9 {
                ahead
            } else {
                -dot(n, cplane[3])
            };
            n.map(|c| if ahead < 0.0 { -c * size } else { c * size })
        }
    };
    Ok(Light {
        length,
        width,
        ..new_light(LIGHT_RECTANGULAR, corner, direction, 0.0)
    })
}

/// The ClippingPlane rectangle from two corners in `cplane` (origin, x, y, z).
pub(super) fn rectangle(a: P3, b: P3, cplane: [P3; 4]) -> Option<ClippingPlane> {
    let [_, x, y, z] = cplane;
    let d = sub(b, a);
    let (u, v) = (dot(d, x), dot(d, y));
    if u.abs() < 1e-12 || v.abs() < 1e-12 {
        return None;
    }
    // The first corner projected into the CPlane through `a` (its own height kept).
    let o = a;
    Some(ClippingPlane {
        plane: [o, x, y, z],
        extents: [u.min(0.0), u.max(0.0), v.min(0.0), v.max(0.0)],
        enabled: true,
        viewports: Vec::new(),
        depth_enabled: false,
        participation: Default::default(),
        depth: 0.0,
    })
}

/// ClippingPlane's way of drawing its rectangle (one run; reset when the command starts).
/// MEASURED (help: commands/clippingplane, the Rectangle options): Default "two opposite
/// corners"; 3Point "two adjacent corner locations and a location on the opposite side";
/// EdgeMidpoint "the midpoint of the first edge, an end of the edge, and a location on the
/// opposite side"; Vertical "perpendicular to the construction plane"; Center "the center
/// point and a corner".
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum ClipMode {
    #[default]
    Corners,
    Center,
    ThreePoint,
    EdgeMidpoint,
    Vertical,
    /// A curve, the centre on it, then a corner (see the module notes).
    AroundCurve,
}

impl ClipMode {
    /// The picks the mode takes.
    fn picks(self) -> usize {
        match self {
            ClipMode::Corners | ClipMode::Center | ClipMode::AroundCurve => 2,
            _ => 3,
        }
    }
}

/// The rectangle with corner `a`, adjacent corner `b` and the opposite side through `s`,
/// in the plane of the three points. The normal is turned to face the viewer (`forward`
/// is the view direction): OURS, so what lies between the eye and the plane is cut away,
/// as a Default plane drawn in a plan view does.
fn three_point(a: P3, b: P3, s: P3, forward: P3) -> Option<ClippingPlane> {
    let e = sub(b, a);
    let l = len(e);
    if l < 1e-12 {
        return None;
    }
    let x = [e[0] / l, e[1] / l, e[2] / l];
    let q = sub(s, a);
    let t = dot(q, x);
    let w = [q[0] - x[0] * t, q[1] - x[1] * t, q[2] - x[2] * t];
    let h = len(w);
    if h < 1e-12 * l.max(1.0) {
        return None;
    }
    let mut y = [w[0] / h, w[1] / h, w[2] / h];
    let mut z = cross(x, y);
    let mut v = [0.0, h];
    if dot(z, forward) > 0.0 {
        y = y.map(|c| -c);
        z = z.map(|c| -c);
        v = [-h, 0.0];
    }
    Some(ClippingPlane {
        plane: [a, x, y, z],
        extents: [0.0, l, v[0], v[1]],
        enabled: true,
        viewports: Vec::new(),
        depth_enabled: false,
        participation: Default::default(),
        depth: 0.0,
    })
}

/// AroundCurve: the rectangle centred at `c`, perpendicular to `tangent` (its normal),
/// sized by `corner` taken into that plane (see the module notes, OURS).
fn around_curve(c: P3, tangent: P3, corner: P3, up: P3) -> Option<ClippingPlane> {
    let [x, y, z] = narwhal_pure_core::picture_frame::perpendicular_curve_basis(tangent, up)?;
    let d = sub(corner, c);
    let (u, v) = (dot(d, x).abs(), dot(d, y).abs());
    if u < 1e-12 || v < 1e-12 {
        return None;
    }
    Some(ClippingPlane {
        plane: [c, x, y, z],
        extents: [-u, u, -v, v],
        enabled: true,
        viewports: Vec::new(),
        depth_enabled: false,
        participation: Default::default(),
        depth: 0.0,
    })
}

/// The ClippingPlane rectangle for `mode` from its picks.
pub(super) fn mode_rectangle(
    mode: ClipMode,
    p: &[P3],
    cplane: [P3; 4],
    forward: P3,
) -> Option<ClippingPlane> {
    let [_, cx, cy, cz] = cplane;
    match mode {
        ClipMode::Corners => rectangle(p[0], p[1], cplane),
        ClipMode::Center => {
            // DERIVED: the corner taken into the CPlane through the centre; the opposite
            // corner is its mirror through the centre.
            let (c, d) = (p[0], sub(p[1], p[0]));
            let (u, v) = (dot(d, cx), dot(d, cy));
            let k = [0, 1, 2].map(|i| c[i] + cx[i] * u + cy[i] * v);
            let a = [0, 1, 2].map(|i| 2.0 * c[i] - k[i]);
            rectangle(a, k, cplane)
        }
        ClipMode::ThreePoint => three_point(p[0], p[1], p[2], forward),
        ClipMode::EdgeMidpoint => {
            // The corners as the Rectangle command's EdgeMidpoint solves them.
            let c = narwhal_pure_core::primitive_modes::solve_rect_edge_midpoint(
                p[0], p[1], p[2], cx, cy,
            )
            .ok()?;
            three_point(c[0], c[1], c[2], forward)
        }
        ClipMode::Vertical => {
            // DERIVED (Rectangle Vertical): the edge lies in the CPlane through its start,
            // the height runs along the CPlane Z.
            let d = sub(p[1], p[0]);
            let t = dot(d, cz);
            let b = [0, 1, 2].map(|i| p[1][i] - cz[i] * t);
            let hgt = dot(sub(p[2], p[0]), cz);
            let s = [0, 1, 2].map(|i| b[i] + cz[i] * hgt);
            three_point(p[0], b, s, forward)
        }
        // The centre (on the curve) and a corner; `p[2]` is the curve tangent there.
        ClipMode::AroundCurve => around_curve(p[0], p[2], p[1], cz),
    }
}

/// Puts `cam` at the spotlight, looking along it with the cone filling the shorter side;
/// false (and unchanged) when the light has no direction.
pub(super) fn look_through(cam: &mut crate::camera::Camera, l: &Light) -> bool {
    let far = len(l.direction);
    if !(far.is_finite() && far > 1e-12) {
        return false;
    }
    let f = unit(l.direction);
    let up0 = if f[2].abs() < 0.99 {
        [0.0, 0.0, 1.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let right = unit(cross(f, up0));
    let up = cross(right, f);
    let back = [-f[0], -f[1], -f[2]];
    let Some(q) = narwhal_ui_core::view_gizmo::quat_from_columns(right, up, back) else {
        return false;
    };
    cam.parallel = false;
    cam.rotation = q;
    cam.distance = far;
    cam.target = [0, 1, 2].map(|i| l.location[i] + l.direction[i]);
    let half = l.spot_angle.to_degrees();
    if half > 0.0 && half < 89.0 {
        cam.set_half_angle_deg(half);
    }
    true
}

impl App {
    fn special_state(&mut self) -> Option<(&'static str, &mut State)> {
        let r = self.shapec.as_mut()?;
        Some((r.name, &mut r.step))
    }

    /// Commands that run at once (the selections, DisableClippingPlane with a selection).
    pub(super) fn cliplight_begin(&mut self, name: &str, picked: &[String]) -> Option<Changed> {
        match name {
            "SelClippingPlane" | "SelClippingPlaneInViewport" | "SelLight" => {
                Some(self.select_specials(name))
            }
            "DisableClippingPlane" if !picked.is_empty() => {
                Some(self.disable_clipping_planes(picked.to_vec()))
            }
            // One preselected object: taken as the spotlight.
            _ if first_ask(name) == Ask::Light && picked.len() == 1 => {
                let name = *STEPPED.iter().find(|n| **n == name)?;
                self.step_begin_for(name);
                Some(self.cliplight_light(picked[0].clone()))
            }
            _ => None,
        }
    }

    fn select_specials(&mut self, name: &str) -> Changed {
        let Some(a) = self.history.authority.as_ref() else {
            return self.shapec_end(format!("{name}: no document"), false);
        };
        // SelClippingPlaneInViewport (#95): only those that are on and clip the active
        // viewport, asked as the drawing asks.
        let here = (name == "SelClippingPlaneInViewport")
            .then(|| crate::special::planes_clipping(&self.scene.doc, self.scene.active));
        let clip = here.is_some() || name == "SelClippingPlane";
        let mut added = 0;
        for (k, o) in self.scene.doc.objects.iter().enumerate() {
            let id = hd::Id(o.id);
            let hit = if clip {
                here.as_ref().map_or_else(
                    || a.doc.clipping_plane(id).is_some(),
                    |ids| ids.contains(&o.id),
                )
            } else {
                a.doc.light(id).is_some()
            };
            if hit && !self.scene.doc.locked.contains(&o.id) {
                let k = k as u32;
                if let Err(at) = self.scene.selected.binary_search(&k) {
                    self.scene.selected.insert(at, k);
                    added += 1;
                }
            }
        }
        let what = if clip { "clipping plane" } else { "light" };
        let s = if added == 1 { "" } else { "s" };
        let msg = if added == 0 && here.is_some() {
            format!("{name}: no clipping planes to select in this viewport")
        } else if added == 0 {
            format!("{name}: no {what}s to select")
        } else {
            format!("{added} {what}{s} added to selection")
        };
        let c = self.shapec_end(msg, false);
        Changed { redraw: true, ..c }
    }

    /// Commits one Undo record replacing or adding objects; refreshes the display.
    pub(super) fn special_commit(
        &mut self,
        undo: &str,
        f: impl FnOnce(&mut hd::Transaction, hd::Id) -> Result<usize, String>,
    ) -> Result<usize, String> {
        self.ensure_authority()?;
        let a = self.history.authority.as_mut().expect("set above");
        let layer = a.layer()?;
        let mut t = a.doc.begin(undo);
        match f(&mut t, layer) {
            Ok(0) => {
                t.cancel();
                Ok(0)
            }
            Ok(n) => {
                t.commit();
                self.history.refresh_all(&mut self.scene.doc)?;
                self.scene.rebuild();
                Ok(n)
            }
            Err(e) => {
                t.cancel();
                Err(e)
            }
        }
    }

    pub(super) fn special_done(
        &mut self,
        name: &str,
        made: Result<usize, String>,
        what: &str,
    ) -> Changed {
        match made {
            Ok(0) => self.shapec_end(format!("{name}: nothing changed"), false),
            Ok(_) => {
                self.scene.selected.clear();
                self.shapec_end(what.to_string(), true)
            }
            Err(e) => self.shapec_end(format!("{name}: {e}; nothing changed"), false),
        }
    }

    /// The Properties panel's light On row was clicked: the selected lights turn off when
    /// any is on, else on -- ONE Undo step. MEASURED (help: commands/lights): "Selected
    /// light(s) on/off: Click the button to toggle the selected light(s) on or off". OURS:
    /// a mixed selection turns off (as "Turn On/Off" has one state to go to).
    pub(super) fn toggle_selected_lights(&mut self) -> Changed {
        let ids = self.selected_ids();
        let names = self.selection_names();
        let Some(a) = self.history.authority.as_ref() else {
            return Changed::default();
        };
        let lights: Vec<(hd::Id, Light)> = ids
            .iter()
            .filter_map(|id| a.doc.light(*id).map(|l| (*id, l)))
            .collect();
        if lights.is_empty() {
            self.hud.cmd.message("Properties: no light selected");
            return Changed {
                redraw: true,
                ..Default::default()
            };
        }
        let on = !lights.iter().any(|(_, l)| l.on);
        let n = lights.len();
        let made = self.special_commit("Light On/Off", |t, _| {
            for (id, mut l) in lights {
                l.on = on;
                let o = t
                    .document()
                    .object_with_light(id, &l)
                    .map_err(|e| e.message().to_string())?;
                t.replace_object(o).map_err(|e| e.message().to_string())?;
            }
            Ok(n)
        });
        let done = made
            .map(|n| {
                format!(
                    "Properties: turned {n} light{} {}",
                    if n == 1 { "" } else { "s" },
                    if on { "on" } else { "off" }
                )
            })
            .map_err(|e| format!("Properties: {e}"));
        // The commit rebuilds the scene: the light is selected again by name.
        let c = self.after_layer_edit(Ok(done.unwrap_or_else(|e| e)));
        self.select_names(&names);
        self.sync();
        c
    }

    pub(super) fn disable_clipping_planes(&mut self, picked: Vec<String>) -> Changed {
        let ids: Vec<hd::Id> = self
            .scene
            .doc
            .objects
            .iter()
            .filter(|o| picked.contains(&o.id_string()))
            .map(|o| hd::Id(o.id))
            .collect();
        let made = self.special_commit("DisableClippingPlane", |t, _| {
            let mut n = 0;
            for id in ids {
                let Some(mut c) = t.document().clipping_plane(id) else {
                    continue;
                };
                if !c.enabled {
                    continue;
                }
                c.enabled = false;
                let o = t
                    .document()
                    .object_with_clipping_plane(id, &c)
                    .map_err(|e| e.message().to_string())?;
                t.replace_object(o).map_err(|e| e.message().to_string())?;
                n += 1;
            }
            Ok(n)
        });
        let msg = match &made {
            Ok(n) => format!(
                "{n} clipping plane{} disabled",
                if *n == 1 { "" } else { "s" }
            ),
            _ => String::new(),
        };
        if made == Ok(0) {
            return self.shapec_end(
                "DisableClippingPlane: no enabled clipping plane selected; nothing changed".into(),
                false,
            );
        }
        self.special_done("DisableClippingPlane", made, &msg)
    }

    /// A clipping plane Properties row clicked: `Flip Direction` swaps the clipped side
    /// of every selected plane (help: "Swaps the clipped and unclipped directions"),
    /// `Custom Depth` turns custom depth on or off; one Undo step.
    pub(super) fn edit_selected_clips(&mut self, what: &'static str) -> Changed {
        let flip = what == "Flip Direction";
        let on = !self.selected_clips().iter().any(|(_, c)| c.depth_enabled);
        self.edit_clips(what, |c| {
            if flip {
                // The y axis and normal reversed: the same rectangle, the other side.
                let [o, x, y, z] = c.plane;
                c.plane = [o, x, y.map(|v| -v), z.map(|v| -v)];
                let [x0, x1, y0, y1] = c.extents;
                c.extents = [x0, x1, -y1, -y0];
            } else {
                c.depth_enabled = on;
            }
            match (flip, on) {
                (true, _) => "flipped",
                (false, true) => "custom depth on for",
                (false, false) => "custom depth off for",
            }
            .to_string()
        })
    }

    /// The selected clipping planes.
    pub(super) fn selected_clips(&self) -> Vec<(hd::Id, ClippingPlane)> {
        let Some(a) = self.history.authority.as_ref() else {
            return Vec::new();
        };
        self.selected_ids()
            .iter()
            .filter_map(|id| a.doc.clipping_plane(*id).map(|c| (*id, c)))
            .collect()
    }

    /// Edits every selected clipping plane with `edit` (which says what it did, as
    /// "flipped"), ONE Undo step named `what`; the planes stay selected.
    pub(super) fn edit_clips(
        &mut self,
        what: &str,
        mut edit: impl FnMut(&mut ClippingPlane) -> String,
    ) -> Changed {
        let names = self.selection_names();
        let clips = self.selected_clips();
        if clips.is_empty() {
            self.hud
                .cmd
                .message("Properties: no clipping plane selected");
            return Changed {
                redraw: true,
                ..Default::default()
            };
        }
        let n = clips.len();
        let mut said = String::new();
        let made = self.special_commit(what, |t, _| {
            let mut changed = 0;
            for (id, mut c) in clips {
                let before = c.clone();
                said = edit(&mut c);
                if c == before {
                    continue;
                }
                let o = t
                    .document()
                    .object_with_clipping_plane(id, &c)
                    .map_err(|e| e.message().to_string())?;
                t.replace_object(o).map_err(|e| e.message().to_string())?;
                changed += 1;
            }
            Ok(changed)
        });
        let s = if n == 1 { "" } else { "s" };
        let done = made
            .map(|k| {
                if k == 0 {
                    "Properties: nothing changed".to_string()
                } else {
                    format!("Properties: {said} {k} clipping plane{s}")
                }
            })
            .map_err(|e| format!("Properties: {e}"));
        let c = self.after_layer_edit(Ok(done.unwrap_or_else(|e| e)));
        self.select_names(&names);
        self.sync();
        c
    }

    /// Views Clipped row `k` (pane `k`) clicked: the selected planes clip that view, or
    /// stop clipping it. MEASURED (help): "The checkboxes toggle the clipping state of the
    /// selected clipping plane in the viewports."
    pub(super) fn toggle_clip_view(&mut self, k: usize) -> Changed {
        if k >= self.scene.views.len() {
            return Changed::default();
        }
        let mine = hd::Id(crate::special::view_id(k));
        let file = self.scene.doc.view_ids.get(k).copied().map(hd::Id);
        let is = move |v: &hd::Id| *v == mine || Some(*v) == file;
        let on = !self
            .selected_clips()
            .iter()
            .any(|(_, c)| c.viewports.iter().any(is));
        let name = self.scene.views[k].name.clone();
        self.edit_clips("Views Clipped", |c| {
            c.viewports.retain(|v| !is(v));
            if on {
                c.viewports.push(mine);
            }
            format!(
                "{} {name} for",
                if on { "clips" } else { "no longer clips" }
            )
        })
    }

    /// Reset Views: MEASURED (help) "Disables the current Clipping Plane in all
    /// viewports" (it clips none; the plane stays enabled).
    pub(super) fn reset_clip_views(&mut self) -> Changed {
        self.edit_clips("Reset Views", |c| {
            c.viewports.clear();
            "reset the views of".into()
        })
    }

    /// Objects Clipped picked: All, Include Selected or Exclude Selected.
    pub(super) fn set_objects_clipped(&mut self, enabled: bool, exclusion: bool) -> Changed {
        self.edit_clips("Objects Clipped", |c| {
            c.participation.enabled = enabled;
            if enabled {
                c.participation.exclusion = exclusion;
            }
            format!(
                "Objects Clipped {} for",
                super::props::objects_clipped_word(&c.participation)
            )
        })
    }

    /// The Objects or Layers list cleared (MEASURED help: "Click the button to clear the
    /// list").
    pub(super) fn clear_clip_list(&mut self, layers: bool) -> Changed {
        self.edit_clips("Objects Clipped", |c| {
            if layers {
                c.participation.layers.clear();
                "cleared the layer list of".into()
            } else {
                c.participation.objects.clear();
                "cleared the object list of".into()
            }
        })
    }

    /// A layer added to (or, listed already, removed from) the Layers list.
    pub(super) fn toggle_clip_layer(&mut self, layer: i32) -> Changed {
        let on = !self
            .selected_clips()
            .iter()
            .any(|(_, c)| c.participation.layers.contains(&layer));
        self.edit_clips("Objects Clipped", |c| {
            c.participation.layers.retain(|l| *l != layer);
            if on {
                c.participation.layers.push(layer);
            }
            if on {
                "added a layer to"
            } else {
                "removed a layer from"
            }
            .into()
        })
    }

    /// The Objects row's "Add objects": MEASURED (help) "Click the button to add objects
    /// for custom clipping". The selected plane is remembered, objects are picked (Enter
    /// ends), then added to its list ([`App::clip_objects_picked`]).
    pub(super) fn begin_clip_objects(&mut self) -> Changed {
        let clips = self.selected_clips();
        if clips.is_empty() {
            self.hud
                .cmd
                .message("Properties: no clipping plane selected");
            return Changed {
                redraw: true,
                ..Default::default()
            };
        }
        self.shapec_sticky.step.clip_target = clips.iter().map(|(id, _)| *id).collect();
        self.scene.selected.clear();
        self.step_begin_for(CLIP_OBJECTS);
        Changed {
            redraw: true,
            ..Default::default()
        }
    }

    /// The objects picked for the remembered planes' Objects lists (not the planes
    /// themselves); ONE Undo step; the planes are selected again.
    pub(super) fn clip_objects_picked(&mut self, picked: Vec<String>) -> Changed {
        let targets = std::mem::take(&mut self.shapec_sticky.step.clip_target);
        let ids: Vec<hd::Id> = picked
            .iter()
            .filter_map(|p| self.scene.doc.objects.iter().find(|o| o.id_string() == *p))
            .map(|o| hd::Id(o.id))
            .filter(|id| !targets.contains(id))
            .collect();
        self.shapec = None;
        self.scene.selected = self
            .scene
            .doc
            .objects
            .iter()
            .enumerate()
            .filter(|(_, o)| targets.contains(&hd::Id(o.id)))
            .map(|(k, _)| k as u32)
            .collect();
        let n = ids.len();
        let c = self.edit_clips("Objects Clipped", |c| {
            for id in &ids {
                if !c.participation.objects.contains(id) {
                    c.participation.objects.push(*id);
                }
            }
            format!("added {n} object(s) to the list of")
        });
        self.shapec_ask();
        c
    }

    /// A press on the selected clipping plane's depth point (custom depth on, one plane
    /// selected, within the curve pick aperture) starts a depth drag. MEASURED (help):
    /// "The custom depth can be adjusted interactively by moving this point". OURS: the
    /// point is live while the plane is selected (no PointsOn needed), moves along the
    /// plane's normal only, and the new depth applies on release.
    pub(super) fn clip_depth_press(&mut self, x: f64, y: f64) -> bool {
        let [k] = self.scene.selected[..] else {
            return false;
        };
        let Some(o) = self.scene.doc.objects.get(k as usize) else {
            return false;
        };
        let id = hd::Id(o.id);
        let Some(c) = self
            .history
            .authority
            .as_ref()
            .and_then(|a| a.doc.clipping_plane(id))
        else {
            return false;
        };
        let (Some(p), Some(view)) = (crate::special::depth_point(&c), self.scene.view_at(x, y))
        else {
            return false;
        };
        let Some((sx, sy)) = crate::snap::project(&self.scene.views[view].camera, p) else {
            return false;
        };
        if (sx - x).hypot(sy - y) > crate::pick::CURVE_PICK_PX {
            return false;
        }
        self.clip_depth_drag = Some(ClipDepthDrag {
            view,
            press: [x, y],
            depth: c.depth,
            moved: false,
            plane: c,
        });
        self.hud.cmd.message("Drag the depth point");
        true
    }

    /// Pointer motion during a depth drag.
    pub(super) fn clip_depth_motion(&mut self, x: f64, y: f64) {
        let Some(g) = self.clip_depth_drag.as_ref() else {
            return;
        };
        let (o, d) = self.scene.views[g.view].camera.ray(x, y);
        let depth = crate::special::depth_from_ray(&g.plane, o, d);
        let g = self.clip_depth_drag.as_mut().expect("checked");
        if let Some(depth) = depth {
            g.depth = depth;
        }
        if !narwhal_ui_core::selection_gesture::is_click(g.press[0], g.press[1], x, y) {
            g.moved = true;
        }
    }

    /// The release: the new depth as ONE Undo step (none for a click).
    pub(super) fn clip_depth_release(&mut self, x: f64, y: f64) -> Changed {
        self.clip_depth_motion(x, y);
        let g = self.clip_depth_drag.take().expect("checked");
        if !g.moved || g.depth == g.plane.depth {
            return Changed {
                redraw: true,
                ..Default::default()
            };
        }
        let depth = g.depth;
        self.edit_clips("Depth", |c| {
            c.depth = depth;
            format!(
                "depth {} for",
                narwhal_command_core::text::format_num(depth)
            )
        })
    }

    /// Esc during a depth drag: nothing applied.
    pub(super) fn clip_depth_cancel(&mut self) -> bool {
        self.clip_depth_drag.take().is_some()
    }

    /// The viewport ids ClippingPlane's `Viewports=` names.
    fn clip_view_ids(&self, views: &Views) -> Result<Vec<hd::Id>, String> {
        let ids = |k: usize| hd::Id(crate::special::view_id(k));
        Ok(match views {
            Views::All => (0..self.scene.views.len()).map(ids).collect(),
            Views::Active => vec![ids(self.scene.active)],
            Views::Named(names) => {
                let mut out = Vec::new();
                for n in names {
                    let k = self
                        .scene
                        .views
                        .iter()
                        .position(|v| v.name.eq_ignore_ascii_case(n))
                        .ok_or_else(|| format!("no viewport named {n}"))?;
                    out.push(ids(k));
                }
                out
            }
        })
    }

    /// ClippingPlane AroundCurve: the curve picked (or named).
    pub(super) fn cliplight_curve(&mut self, id: String) -> Changed {
        let Some(o) = self.scene.doc.objects.iter().find(|o| o.id_string() == id) else {
            return Changed::default();
        };
        let label = self.label_of(hd::Id(o.id));
        let crate::document::Geometry::Curve(c) = &o.geometry else {
            return self.step_say(format!("ClippingPlane: '{label}' is not a curve"));
        };
        let c = c.clone();
        self.scene.selected.clear();
        let st = self.special_state().expect("running").1;
        st.clip_curve = Some(c);
        st.ask = Ask::Special(0);
        self.step_say(String::new())
    }

    /// A number typed at a step (Spotlight's radius); `None`: not handled here.
    pub(super) fn cliplight_input(&mut self, word: &str) -> Option<Changed> {
        let (name, st) = self.special_state()?;
        if name == "ClippingPlane"
            && st.ask == Ask::Special(0)
            && word.trim().eq_ignore_ascii_case("AroundCurve")
        {
            st.ask = Ask::ClipCurve;
            self.shapec_sticky.step.clip_mode = ClipMode::AroundCurve;
            return Some(self.step_say(String::new()));
        }
        if name == "RectangularLight" {
            let n = word.trim().parse::<f64>();
            match st.ask {
                Ask::Special(0) if word.trim().eq_ignore_ascii_case("Target") => {
                    st.ask = Ask::Special(TARGET);
                    return Some(self.step_say(String::new()));
                }
                Ask::Special(k @ (1 | 2)) => {
                    let n = n.ok()?;
                    let what = ["length", "width"][usize::from(k) - 1];
                    if !(n.is_finite() && n > 0.0) {
                        return Some(
                            self.step_say(format!("RectangularLight: type a positive {what}")),
                        );
                    }
                    let c = st.points[0];
                    let along = (k == 2).then(|| sub(st.points[1], c));
                    let [_, x, _, z] = self.scene.camera().cplane;
                    let d = match along.map(|l| cross(z, unit(l))) {
                        None => x,
                        Some(w) if len(w) > 1e-9 => unit(w),
                        // The length runs along the CPlane Z.
                        Some(_) => x,
                    };
                    return Some(self.cliplight_point([0, 1, 2].map(|i| c[i] + d[i] * n)));
                }
                _ => return None,
            }
        }
        if name == "Spotlight" && st.ask == Ask::Special(1) {
            if let Ok(r) = word.trim().parse::<f64>() {
                if !(r.is_finite() && r > 0.0) {
                    return Some(self.step_say("Spotlight: type a positive radius".into()));
                }
                let c = st.points[0];
                st.points.push([c[0] + r, c[1], c[2]]);
                st.ask = Ask::Special(2);
                return Some(self.step_say(String::new()));
            }
        }
        None
    }

    /// A point at a `Special` step.
    pub(super) fn cliplight_point(&mut self, p: P3) -> Changed {
        let cplane = self.scene.camera().cplane;
        let forward = self.scene.camera().forward();
        let mode = self.shapec_sticky.step.clip_mode;
        let (name, st) = self.special_state().expect("running");
        if name == "ClippingPlane" && mode == ClipMode::AroundCurve && st.points.is_empty() {
            // The centre: the curve's exact closest point, and its tangent there.
            let Some(curve) = st.clip_curve.clone() else {
                return self.step_say(String::new());
            };
            return match super::picture::around_point(&curve, p) {
                Ok((at, tangent)) => {
                    let st = self.special_state().expect("running").1;
                    st.points.push(at);
                    st.clip_tangent = tangent;
                    st.ask = Ask::Special(1);
                    self.step_say(String::new())
                }
                Err(e) => self.step_say(format!("ClippingPlane: {e}")),
            };
        }
        if name == "RectangularLight" && st.ask == Ask::Special(TARGET) {
            st.light_target = Some(p);
            st.ask = Ask::Special(0);
            return self.step_say(String::new());
        }
        let target = st.light_target;
        st.points.push(p);
        let k = st.points.len();
        let mut pts = st.points.clone();
        if mode == ClipMode::AroundCurve {
            pts.push(st.clip_tangent);
        }
        match (name, k) {
            ("ClippingPlane", k) if k == mode.picks() => {
                let Some(mut c) = mode_rectangle(mode, &pts, cplane, forward) else {
                    let st = self.special_state().expect("running").1;
                    st.points.pop();
                    return self.step_say(
                        "ClippingPlane: those points make no rectangle; pick another".into(),
                    );
                };
                c.depth_enabled = self.shapec_sticky.step.clip_depth_on;
                c.depth = self.shapec_sticky.step.clip_depth;
                let views = self.shapec_sticky.step.clip_views.clone();
                c.viewports = match self.clip_view_ids(&views) {
                    Ok(v) => v,
                    Err(e) => return self.shapec_end(format!("ClippingPlane: {e}"), false),
                };
                let made = self.special_commit("ClippingPlane", |t, layer| {
                    t.add_clipping_plane(&c, layer)
                        .map(|_| 1)
                        .map_err(|e| e.message().to_string())
                });
                self.special_done("ClippingPlane", made, "Added 1 clipping plane")
            }
            ("PointLight", 1) => {
                let l = new_light(LIGHT_POINT, p, [0.0, 0.0, -1.0], 0.0);
                self.add_light_done("PointLight", l, "point")
            }
            ("DirectionalLight", 2) => {
                // The target was picked first (MEASURED, see `prompt`).
                let (target, location) = (pts[0], pts[1]);
                let d = sub(target, location);
                if len(d) < 1e-12 {
                    let st = self.special_state().expect("running").1;
                    st.points.pop();
                    return self.step_say("DirectionalLight: pick a different location".into());
                }
                let l = new_light(LIGHT_DIRECTIONAL, location, d, 0.0);
                self.add_light_done("DirectionalLight", l, "directional")
            }
            ("LinearLight", 2) => {
                let length = sub(pts[1], pts[0]);
                if len(length) < 1e-12 {
                    return self.pick_again("LinearLight: pick a different end");
                }
                let l = Light {
                    length,
                    ..new_light(LIGHT_LINEAR, pts[0], cplane[3].map(|c| -c), 0.0)
                };
                self.add_light_done("LinearLight", l, "linear")
            }
            ("RectangularLight", 2) if len(sub(pts[1], pts[0])) < 1e-12 => {
                self.pick_again("RectangularLight: the light needs a length; pick another")
            }
            ("RectangularLight", 3) => {
                let length = sub(pts[1], pts[0]);
                let Some(width) = square_width(length, sub(pts[2], pts[0])) else {
                    return self
                        .pick_again("RectangularLight: the light needs a width; pick another");
                };
                match rectangular_light(pts[0], length, width, target, cplane, forward) {
                    Ok(l) => self.add_light_done("RectangularLight", l, "rectangular"),
                    Err(e) => self.pick_again(&format!("RectangularLight: {e}")),
                }
            }
            ("Spotlight", 3) => {
                let (base, apex) = (pts[0], pts[2]);
                let r = len(sub(pts[1], base));
                let d = sub(base, apex);
                let h = len(d);
                if h < 1e-12 || r < 1e-12 {
                    let st = self.special_state().expect("running").1;
                    st.points.pop();
                    return self.step_say(
                        "Spotlight: the cone needs a radius and a height; pick another".into(),
                    );
                }
                let l = new_light(LIGHT_SPOT, apex, d, (r / h).atan());
                self.add_light_done("Spotlight", l, "spot")
            }
            _ => {
                let st = self.special_state().expect("running").1;
                st.ask = Ask::Special(k as u8);
                self.step_say(String::new())
            }
        }
    }

    /// The last point is given back and its step asked again.
    fn pick_again(&mut self, why: &str) -> Changed {
        self.special_state().expect("running").1.points.pop();
        self.step_say(why.into())
    }

    /// The running LinearLight's or RectangularLight's outline to `cursor` (display only).
    pub(super) fn light_preview(&self, cursor: P3) -> Option<Vec<Vec<P3>>> {
        let r = self.shapec.as_ref()?;
        let p = &r.step.points;
        match (r.name, p.len()) {
            ("LinearLight" | "RectangularLight", 1) => Some(vec![vec![p[0], cursor]]),
            ("RectangularLight", 2) => {
                let (a, b) = (p[0], p[1]);
                let Some(w) = square_width(sub(b, a), sub(cursor, a)) else {
                    return Some(vec![vec![a, b]]);
                };
                let far = |q: P3| [0, 1, 2].map(|i| q[i] + w[i]);
                Some(vec![vec![a, b, far(b), far(a), a]])
            }
            _ => None,
        }
    }

    fn add_light_done(&mut self, name: &str, l: Light, kind: &str) -> Changed {
        let made = self.special_commit(name, |t, layer| {
            t.add_light(&l, layer)
                .map(|_| 1)
                .map_err(|e| e.message().to_string())
        });
        self.special_done(name, made, &format!("Added 1 {kind} light"))
    }

    /// The light picked at an `Ask::Light` step.
    pub(super) fn cliplight_light(&mut self, id: String) -> Changed {
        let (name, _) = self.special_state().expect("running");
        let Some(o) = self.scene.doc.objects.iter().find(|o| o.id_string() == id) else {
            return Changed::default();
        };
        let hid = hd::Id(o.id);
        if edits_light(name) {
            return self.edit_light_picked(name, hid);
        }
        let label = self.label_of(hid);
        let light = self
            .history
            .authority
            .as_ref()
            .and_then(|a| a.doc.light(hid));
        let Some(l) = light.filter(|l| matches!(l.style, LIGHT_SPOT | 6)) else {
            return self.step_say(format!("{name}: '{label}' is not a spotlight"));
        };
        if name == "SetViewToSpotlight" {
            return self.view_to_spotlight(&l);
        }
        self.spotlight_to_view(Some((hid, l)))
    }

    fn view_to_spotlight(&mut self, l: &Light) -> Changed {
        let k = self.scene.active;
        if !look_through(&mut self.scene.views[k].camera, l) {
            return self.shapec_end(
                "SetViewToSpotlight: the light has no direction".into(),
                false,
            );
        }
        self.vpc = None;
        let c = self.shapec_end(
            "SetViewToSpotlight: the view looks through the light".into(),
            false,
        );
        Changed { redraw: true, ..c }
    }

    /// SetSpotlightToView on `light`, or a new spotlight (NewSpotlight).
    fn spotlight_to_view(&mut self, light: Option<(hd::Id, Light)>) -> Changed {
        let cam = self.scene.camera();
        let eye = cam.eye();
        let d = sub(cam.target, eye);
        let half = cam.half_angle_deg().to_radians();
        let made = self.special_commit("SetSpotlightToView", |t, layer| {
            let doc = t.document();
            match light {
                Some((id, mut l)) => {
                    l.location = eye;
                    l.direction = d;
                    let o = doc
                        .object_with_light(id, &l)
                        .map_err(|e| e.message().to_string())?;
                    t.replace_object(o).map_err(|e| e.message().to_string())?;
                }
                None => {
                    t.add_light(&new_light(LIGHT_SPOT, eye, d, half), layer)
                        .map_err(|e| e.message().to_string())?;
                }
            }
            Ok(1)
        });
        self.special_done(
            "SetSpotlightToView",
            made,
            "SetSpotlightToView: the spotlight matches the view",
        )
    }

    /// Enter at SetSpotlightToView's pick after NewSpotlight: make the new light.
    pub(super) fn cliplight_enter(&mut self) -> Option<Changed> {
        let (name, st) = self.special_state()?;
        if name == "SetSpotlightToView" && st.ask == Ask::Light && self.shapec_sticky.step.new_spot
        {
            self.shapec_sticky.step.new_spot = false;
            return Some(self.spotlight_to_view(None));
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;

    fn said(a: &App, s: &str) -> bool {
        a.hud.cmd.transcript().iter().any(|l| l.contains(s))
    }
    fn doc(a: &App) -> &hd::Document {
        &a.history.authority.as_ref().unwrap().doc
    }
    fn close(p: P3, q: P3) -> bool {
        (0..3).all(|i| (p[i] - q[i]).abs() < 1e-9)
    }

    /// Each command runs in the host, is offered on the command line and has a help line.
    #[test]
    fn every_command_is_reachable() {
        for n in NAMES {
            assert!(crate::app::HOST_RUN_COMMANDS.contains(n), "{n}");
            let key = n.to_ascii_lowercase();
            assert!(
                crate::app::HOST_DISPATCH_KEYS.contains(&key.as_str()),
                "{n}"
            );
            assert!(crate::help_lines::HELP.iter().any(|(k, _)| k == n), "{n}");
        }
    }

    #[test]
    fn clipping_plane_adds_one_plane_for_the_chosen_views_in_one_undo() {
        let mut a = app();
        typed(
            &mut a,
            "ClippingPlane\nViewports=Perspective\n-5,-5,0\n5,5,0\n",
        );
        let planes = doc(&a).clipping_planes();
        assert_eq!(planes.len(), 1, "{:?}", a.hud.cmd.transcript());
        let c = &planes[0].1;
        assert!(c.enabled);
        let k = a
            .scene
            .views
            .iter()
            .position(|v| v.name == "Perspective")
            .unwrap();
        assert_eq!(c.viewports, vec![hd::Id(crate::special::view_id(k))]);
        // The CPlane (Perspective: world Top) normal +Z: above is clipped.
        assert!(c.clips([0.0, 0.0, 1.0]) && !c.clips([0.0, 0.0, -1.0]));
        assert_eq!(crate::special::view_clips(&a.scene.doc, k).len(), 1);
        assert!(crate::special::view_clips(&a.scene.doc, (k + 1) % 4).is_empty());
        typed(&mut a, "Undo\n");
        assert!(doc(&a).clipping_planes().is_empty());
        // Esc adds nothing.
        typed(&mut a, "ClippingPlane\n0,0,0\n\n");
        assert!(doc(&a).clipping_planes().is_empty());
    }

    /// #95: only the planes that are on and clip the active viewport; not those of other
    /// viewports, turned off, locked or hidden. No Undo step.
    #[test]
    fn sel_clipping_plane_in_viewport_takes_those_that_clip_here() {
        let mut a = crate::app::tests::four_views();
        let pane = |a: &App, n: &str| a.scene.views.iter().position(|v| v.name == n).unwrap();
        let (top, front, right) = (pane(&a, "Top"), pane(&a, "Front"), pane(&a, "Right"));
        a.scene.active = top;
        for views in ["Top", "Front", "All"] {
            let text = format!("ClippingPlane\nViewports={views}\n-5,-5,0\n5,5,0\n");
            typed(&mut a, &text);
        }
        typed(&mut a, "Line\n0,0,0\n1,0,0\n");
        assert_eq!(doc(&a).clipping_planes().len(), 3);
        let undos = doc(&a).undo_count();
        let run = |a: &mut App, k: usize| {
            a.scene.active = k;
            a.scene.selected.clear();
            typed(a, "SelClippingPlaneInViewport\n");
            a.scene.selected.clone()
        };
        assert_eq!(run(&mut a, top), vec![0, 2]);
        assert!(said(&a, "2 clipping planes added to selection"));
        assert_eq!(run(&mut a, front), vec![1, 2]);
        assert_eq!(run(&mut a, right), vec![2]);
        assert_eq!(doc(&a).undo_count(), undos);
        // What is selected already stays; only the new ones are counted.
        a.scene.active = top;
        a.scene.selected = vec![0, 3];
        typed(&mut a, "SelClippingPlaneInViewport\n");
        assert_eq!(a.scene.selected, vec![0, 2, 3]);
        assert!(said(&a, "1 clipping plane added to selection"));
        // Off: the plane of Top no longer clips.
        a.scene.selected = vec![0];
        typed(&mut a, "DisableClippingPlane\n");
        assert_eq!(run(&mut a, top), vec![2]);
        // Locked: left out, and said.
        a.scene.selected = vec![2];
        typed(&mut a, "Lock\n");
        assert!(run(&mut a, top).is_empty());
        assert!(said(&a, "no clipping planes to select in this viewport"));
        typed(&mut a, "Unlock\n");
        assert_eq!(run(&mut a, top), vec![2]);
        // Hidden: it clips nothing, so it is not taken.
        typed(&mut a, "Hide\n");
        assert!(run(&mut a, top).is_empty());
    }

    /// AroundCurve: the centre snaps onto the curve, the rectangle stands perpendicular to
    /// its tangent, sized by the corner; one Undo step.
    #[test]
    fn clipping_plane_around_curve() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n10,0,0\n");
        let line = a.scene.doc.objects[0].id_string();
        typed(&mut a, "ClippingPlane\nAroundCurve\n");
        assert!(said(&a, "Select a curve"), "{:?}", a.hud.cmd.transcript());
        typed(&mut a, &format!("{line}\n4,1,0\n4,2,3\n"));
        let planes = doc(&a).clipping_planes();
        assert_eq!(planes.len(), 1, "{:?}", a.hud.cmd.transcript());
        let c = &planes[0].1;
        assert!(close(c.plane[0], [4.0, 0.0, 0.0]), "{c:?}");
        assert!(close(c.plane[3], [1.0, 0.0, 0.0]), "{c:?}");
        assert!((c.extents[1] - c.extents[0]) * (c.extents[3] - c.extents[2]) > 23.99);
        assert!(c.clips([5.0, 0.0, 0.0]) && !c.clips([3.0, 0.0, 0.0]));
        typed(&mut a, "Undo\n");
        assert!(doc(&a).clipping_planes().is_empty());
    }

    /// CustomDepth and Depth= are saved on the plane and clip beyond the depth in the
    /// views it clips; both are remembered for the next run.
    #[test]
    fn clipping_plane_custom_depth() {
        let mut a = app();
        typed(
            &mut a,
            "ClippingPlane\nViewports=Perspective\nDepth=2.5\n-5,-5,0\n5,5,0\n",
        );
        let c = doc(&a).clipping_planes()[0].1.clone();
        assert!(c.depth_enabled && (c.depth - 2.5).abs() < 1e-12, "{c:?}");
        let k = a
            .scene
            .views
            .iter()
            .position(|v| v.name == "Perspective")
            .unwrap();
        assert_eq!(crate::special::view_clips(&a.scene.doc, k).len(), 2);
        typed(&mut a, "ClippingPlane\n");
        let p = a.prompt();
        assert!(p.contains("CustomDepth=Yes  Depth=2.5"), "{p}");
        typed(&mut a, "CustomDepth\n0,0,1\n1,1,1\n");
        assert!(!doc(&a).clipping_planes()[1].1.depth_enabled);
        typed(&mut a, "ClippingPlane\nDepth=-1\n");
        assert!(said(&a, "Depth is a distance of 0 or more"));
    }

    /// The four drawing options, each through the command line in the Perspective view
    /// (CPlane world Top), each one Undo step. Each corner set fails if its mode is drawn
    /// as two opposite corners instead.
    #[test]
    fn clipping_plane_modes() {
        let mut a = app();
        let has = |c: &ClippingPlane, want: &[P3]| {
            let got = c.corners();
            want.iter().all(|w| got.iter().any(|g| close(*g, *w)))
        };
        let last = |a: &App| doc(a).clipping_planes().last().unwrap().1.clone();
        let undo = doc(&a).undo_count();
        // Center: centre and a corner; the opposite corner mirrors through the centre.
        typed(&mut a, "ClippingPlane\nCenter\n1,1,0\n3,2,0\n");
        assert_eq!(
            doc(&a).clipping_planes().len(),
            1,
            "{:?}",
            a.hud.cmd.transcript()
        );
        let c = last(&a);
        assert!(
            has(&c, &[[-1.0, 0.0, 0.0], [3.0, 2.0, 0.0]]),
            "{:?}",
            c.corners()
        );
        assert_eq!(doc(&a).undo_count(), undo + 1);
        // The mode lasts one run: the next run draws two corners again.
        typed(&mut a, "ClippingPlane\n0,0,0\n2,2,0\n");
        assert!(has(&last(&a), &[[0.0, 0.0, 0.0], [2.0, 2.0, 0.0]]));
        // 3Point: a tilted rectangle in the plane of its three points.
        // Picked so the right-handed normal faces away: it is turned to the viewer.
        typed(&mut a, "ClippingPlane\n3Point\n4,0,0\n0,0,0\n9,3,4\n");
        let c = last(&a);
        assert!(
            has(
                &c,
                &[
                    [0.0, 0.0, 0.0],
                    [4.0, 0.0, 0.0],
                    [4.0, 3.0, 4.0],
                    [0.0, 3.0, 4.0]
                ]
            ),
            "{:?}",
            c.corners()
        );
        // Its normal faces the viewer.
        assert!(dot(c.plane[3], a.scene.camera().forward()) < 0.0);
        // EdgeMidpoint: the edge is centred on the first pick.
        typed(&mut a, "ClippingPlane\nEdgeMidpoint\n0,0,0\n2,0,0\n5,3,0\n");
        assert!(has(
            &last(&a),
            &[
                [-2.0, 0.0, 0.0],
                [2.0, 0.0, 0.0],
                [2.0, 3.0, 0.0],
                [-2.0, 3.0, 0.0]
            ]
        ));
        // Vertical: perpendicular to the CPlane, the edge in it, the height along its Z.
        typed(&mut a, "ClippingPlane\nVertical\n0,0,0\n4,0,1\n7,7,5\n");
        let c = last(&a);
        assert!(
            has(
                &c,
                &[
                    [0.0, 0.0, 0.0],
                    [4.0, 0.0, 0.0],
                    [4.0, 0.0, 5.0],
                    [0.0, 0.0, 5.0]
                ]
            ),
            "{:?}",
            c.corners()
        );
        assert!(
            c.plane[3][2].abs() < 1e-12,
            "vertical: the normal lies in the CPlane"
        );
        assert_eq!(doc(&a).undo_count(), undo + 5);
        // Collinear picks make no rectangle, and nothing is added.
        typed(&mut a, "ClippingPlane\n3Point\n0,0,0\n1,0,0\n2,0,0\n\n");
        assert!(said(&a, "make no rectangle"));
        assert_eq!(doc(&a).clipping_planes().len(), 5);
    }

    #[test]
    fn disable_and_select_clipping_planes() {
        let mut a = app();
        typed(&mut a, "ClippingPlane\n0,0,0\n4,4,0\n");
        typed(&mut a, "Line\n0,0,0\n1,0,0\n");
        typed(&mut a, "SelClippingPlane\n");
        assert_eq!(a.scene.selected.len(), 1, "{:?}", a.hud.cmd.transcript());
        assert!(said(&a, "1 clipping plane added to selection"));
        let undo = doc(&a).undo_count();
        typed(&mut a, "DisableClippingPlane\n");
        assert!(said(&a, "1 clipping plane disabled"));
        assert!(!doc(&a).clipping_planes()[0].1.enabled);
        assert!(
            a.scene.doc.clips.is_empty(),
            "a disabled plane clips nothing"
        );
        assert_eq!(doc(&a).undo_count(), undo + 1);
        // Already disabled: nothing changes and no Undo step.
        typed(&mut a, "SelClippingPlane\nDisableClippingPlane\n");
        assert!(said(&a, "nothing changed"));
        assert_eq!(doc(&a).undo_count(), undo + 1);
        typed(&mut a, "Undo\n");
        assert!(doc(&a).clipping_planes()[0].1.enabled);
    }

    /// Clipping Plane properties, Views Clipped and Objects Clipped (help: commands/
    /// clippingplane): each view toggles, Reset Views clears them, Objects Clipped picks
    /// All / Include / Exclude, Add objects picks objects on the command line (the plane
    /// itself never joins its list), Clear empties it, a layer toggles in the Layers list;
    /// every edit is ONE Undo step, the plane stays selected and the display follows.
    #[test]
    fn clipping_plane_views_and_objects_clipped() {
        use narwhal_host_chrome::PropField as F;
        let mut a = app();
        a.scene.active = 0;
        typed(&mut a, "Line\n-2,1,-1\n2,1,-1\n");
        typed(&mut a, "ClippingPlane\n-5,-5,0\n5,5,0\n");
        typed(&mut a, "SelClippingPlane\n");
        let clip = |a: &App| doc(a).clipping_planes()[0].1.clone();
        let undo = |a: &App| doc(a).undo_count();
        let views = a.scene.views.len();
        assert_eq!(clip(&a).viewports.len(), views, "Viewports=All");
        let u0 = undo(&a);
        let view = |a: &mut App, k: usize| {
            a.edit_property(F::ClipViews, None);
            a.pick_property(k);
        };
        view(&mut a, 1);
        let c = clip(&a);
        assert_eq!(c.viewports.len(), views - 1);
        assert!(!c.viewports.contains(&hd::Id(crate::special::view_id(1))));
        assert_eq!(undo(&a), u0 + 1);
        assert_eq!(a.scene.selected.len(), 1, "the plane stays selected");
        assert!(crate::special::view_clips(&a.scene.doc, 1).is_empty());
        assert_eq!(crate::special::view_clips(&a.scene.doc, 0).len(), 1);
        view(&mut a, 1);
        assert!(clip(&a)
            .viewports
            .contains(&hd::Id(crate::special::view_id(1))));
        view(&mut a, views);
        assert!(clip(&a).viewports.is_empty(), "Reset Views");
        assert!(crate::special::view_clips(&a.scene.doc, 0).is_empty());
        assert_eq!(undo(&a), u0 + 3);
        view(&mut a, 0);
        // Objects Clipped: Exclude Selected.
        a.edit_property(F::ClipObjectsMode, None);
        let layers = doc(&a).layers().len();
        assert_eq!(a.prop_choices.len(), 5 + layers + 1);
        a.pick_property(2);
        let p = clip(&a).participation;
        assert!(p.enabled && p.exclusion, "{p:?}");
        // Add objects: the line is picked, Enter ends.
        a.edit_property(F::ClipObjectsMode, None);
        a.pick_property(3);
        // A click on the picker's row closes it; here the pick is called directly.
        a.hud.prop_popup = None;
        assert!(
            a.prompt().contains("Select objects for custom clipping"),
            "{}",
            a.prompt()
        );
        let line = a
            .scene
            .doc
            .objects
            .iter()
            .position(|o| doc(&a).clipping_plane(hd::Id(o.id)).is_none())
            .unwrap();
        let line_id = a.scene.doc.objects[line].id;
        let (x, y) = crate::snap::project(a.scene.camera(), [0.0, 1.0, -1.0]).unwrap();
        a.click(x, y);
        // The plane itself (its edge) is picked too; it never joins its own list.
        let (ex, ey) = crate::snap::project(a.scene.camera(), [5.0, 0.0, 0.0]).unwrap();
        a.click(ex, ey);
        assert_eq!(a.scene.selected.len(), 2, "both picked");
        typed(&mut a, "\n");
        let p = clip(&a).participation;
        assert_eq!(
            p.objects,
            vec![hd::Id(line_id)],
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(a.scene.selected.len(), 1, "the plane is selected again");
        assert!(doc(&a).clipping_plane(a.selected_ids()[0]).is_some());
        // Exclude Selected: the listed line is spared by the plane.
        assert_eq!(a.scene.doc.clips[0].spares, vec![line_id]);
        let u1 = undo(&a);
        // Layers: the line's layer toggles in, then out.
        a.edit_property(F::ClipObjectsMode, None);
        let layer = doc(&a)
            .layer_index(doc(&a).object(hd::Id(line_id)).unwrap().attributes.layer)
            .unwrap();
        a.pick_property(5 + layer as usize);
        assert_eq!(clip(&a).participation.layers, vec![layer]);
        a.edit_property(F::ClipObjectsMode, None);
        a.pick_property(5 + layer as usize);
        assert!(clip(&a).participation.layers.is_empty());
        // Clear the object list.
        a.edit_property(F::ClipObjectsMode, None);
        a.pick_property(4);
        assert!(clip(&a).participation.objects.is_empty());
        assert_eq!(undo(&a), u1 + 3);
        assert!(
            a.scene.doc.clips[0].spares.is_empty(),
            "nothing listed: none spared"
        );
        // Include Selected with an empty list spares everything; All clips everything.
        a.edit_property(F::ClipObjectsMode, None);
        a.pick_property(1);
        assert_eq!(a.scene.doc.clips[0].spares.len(), a.scene.doc.objects.len());
        a.edit_property(F::ClipObjectsMode, None);
        a.pick_property(0);
        assert!(!clip(&a).participation.enabled);
        a.hud.prop_popup = None;
        typed(&mut a, "Undo\n");
        assert!(clip(&a).participation.enabled, "one Undo step");
    }

    /// Clipping Plane properties, Label (MEASURED help: None / Dot / Text, shown "if the
    /// Clipping Plane was given a name"): the Label row's picker sets the openNURBS
    /// attribute as ONE Undo step, the plane stays selected, and the widget shows the name
    /// as a dot (a screen label at the arrow tip) or as text strokes, or not at all.
    #[test]
    fn clipping_plane_label_shows_the_name() {
        use narwhal_host_chrome::PropField as F;
        let mut a = app();
        typed(&mut a, "ClippingPlane\n-5,-5,0\n5,5,0\n");
        typed(&mut a, "SelClippingPlane\n");
        let id = a.selected_ids()[0];
        let label = |a: &App| doc(a).object(id).unwrap().attributes.clip_label;
        let shown = |a: &App| {
            let k = a
                .scene
                .doc
                .objects
                .iter()
                .position(|o| o.id == id.0)
                .unwrap();
            match &a.scene.doc.objects[k].geometry {
                crate::document::Geometry::Annotation { text, strokes, .. } => {
                    (text.as_ref().map(|t| t.1.clone()), !strokes.is_empty())
                }
                g => panic!("{g:?}"),
            }
        };
        let set = |a: &mut App, k: usize| {
            a.edit_property(F::ClipLabel, None);
            assert_eq!(a.prop_choices.len(), 3, "None, Dot, Text");
            a.pick_property(k);
            a.hud.prop_popup = None;
        };
        let rows = |a: &App| super::super::props::special_rows_for_test(doc(a), id);
        assert!(rows(&a).contains(&("Label".into(), "None".into())));
        // Dot with no name: nothing to show.
        set(&mut a, 1);
        assert_eq!(label(&a), crate::special::LABEL_DOT);
        assert_eq!(shown(&a), (None, false), "an unnamed plane shows no label");
        typed(&mut a, "SetObjectName\nSEC\n");
        typed(&mut a, "SelClippingPlane\n");
        assert_eq!(shown(&a), (Some("SEC".into()), false), "a dot");
        let u0 = doc(&a).undo_count();
        set(&mut a, 2);
        assert_eq!(label(&a), crate::special::LABEL_TEXT);
        assert!(shown(&a).1, "text strokes in the plane");
        assert!(rows(&a).contains(&("Label".into(), "Text".into())));
        assert_eq!(doc(&a).undo_count(), u0 + 1);
        assert_eq!(a.scene.selected.len(), 1, "the plane stays selected");
        set(&mut a, 0);
        assert_eq!(shown(&a), (None, false), "None");
        typed(&mut a, "Undo\n");
        assert_eq!(label(&a), crate::special::LABEL_TEXT, "one Undo step");
        assert!(shown(&a).1);
    }

    /// Section Style (MEASURED help: commands/clippingplane, Section Style By Layer /
    /// Custom; popup sectionstyle, Pattern None / solid / hatch): a cylinder (r 2, z -2..2)
    /// cut by a plane at z = 0 that clips Perspective. The plane's Section Style row sets a
    /// solid red fill as ONE Undo step; the fill is the EXACT OCCT section -- one planar
    /// face, a circle 4 wide in z = 0 -- shown locked (never picked or selected) with the
    /// plane exempt from clipping it; a hatch pattern is refused by name; By Layer and Undo
    /// remove it.
    #[cfg(feature = "exact")]
    #[test]
    fn clipping_plane_section_style_fills_the_exact_cut() {
        use narwhal_host_chrome::PropField as F;
        let mut a = app();
        typed(&mut a, "Cylinder\n0,0,-2\n2\n4\n");
        typed(
            &mut a,
            "ClippingPlane\nViewports=Perspective\n-5,-5,0\n5,5,0\n",
        );
        typed(&mut a, "SelNone\nSelClippingPlane\n");
        let id = a.selected_ids()[0];
        let rows = |a: &App| super::super::props::special_rows_for_test(doc(a), id);
        assert!(rows(&a).contains(&("Section Style".into(), "By Layer".into())));
        assert!(a.scene.doc.sections.is_empty(), "By Layer: no fill (OURS)");
        let set = |a: &mut App, k: usize| {
            a.edit_property(F::ClipSection, None);
            let words: Vec<String> = a
                .hud
                .prop_popup
                .as_ref()
                .expect("picker")
                .1
                .iter()
                .map(|r| r.0.clone())
                .collect();
            assert_eq!(&words[..3], ["By Layer", "None", "Viewport"]);
            assert_eq!(words.last().unwrap(), "Hatch pattern...");
            a.pick_property(k);
            a.hud.prop_popup = None;
        };
        let u0 = doc(&a).undo_count();
        set(&mut a, 3 + 4); // PALETTE[4], red
        assert_eq!(doc(&a).undo_count(), u0 + 1, "one Undo step");
        assert!(rows(&a).contains(&("Section Style".into(), "#FF0000".into())));
        assert_eq!(a.scene.selected.len(), 1, "the plane stays selected");
        let s = &a.scene.doc.sections;
        assert_eq!(s.len(), 1, "one fill");
        let fill = s[0].id;
        assert!(a.scene.doc.locked.contains(&fill), "never picked");
        let o = a.scene.doc.objects.iter().find(|o| o.id == fill).unwrap();
        assert_eq!(o.color, [255, 0, 0, 255]);
        let crate::document::Geometry::Solid(crate::exact::Source::Recipe(r)) = &o.geometry else {
            panic!("{:?}", o.geometry)
        };
        let m = hd::Master::measure(crate::exact::replay(r).unwrap().into()).unwrap();
        let faces = m.summary.get("face_types").unwrap().to_string();
        assert!(
            faces.contains("PLANE") && !faces.contains("CYLINDER"),
            "{faces}"
        );
        let b: Vec<f64> = m.summary["bounds"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_f64().unwrap())
            .collect();
        assert!(b[2].abs() < 1e-7 && b[5].abs() < 1e-7, "in z = 0: {b:?}");
        assert!(
            (b[3] - b[0] - 4.0).abs() < 1e-6,
            "the exact circle, 4 wide: {b:?}"
        );
        let k = a
            .scene
            .doc
            .objects
            .iter()
            .position(|o| o.id == fill)
            .unwrap();
        let slot = s[0].slot;
        assert_eq!(
            crate::special::exempt_masks(&a.scene.doc)[k],
            (1 << slot) | (1 << (8 + slot)),
            "its own plane spares it; only its plane's views draw it"
        );
        typed(&mut a, "SelAll\n");
        assert_eq!(
            a.selected_ids().len(),
            2,
            "SelAll: the cylinder and the plane only"
        );
        typed(&mut a, "SelNone\nSelClippingPlane\n");
        let u1 = doc(&a).undo_count();
        a.edit_property(F::ClipSection, None);
        let hatch = a.prop_choices.len() - 1;
        a.pick_property(hatch);
        a.hud.prop_popup = None;
        let said = a.hud.cmd.transcript().join("\n");
        assert!(
            said.contains("hatch pattern section fill is not implemented"),
            "{said}"
        );
        assert_eq!(doc(&a).undo_count(), u1, "refused: nothing changed");
        set(&mut a, 1);
        assert!(a.scene.doc.sections.is_empty(), "None: no fill");
        assert!(rows(&a).contains(&("Section Style".into(), "None".into())));
        set(&mut a, 2);
        assert_eq!(
            a.scene.doc.sections.len(),
            1,
            "Viewport: the object's colour"
        );
        set(&mut a, 0);
        assert!(a.scene.doc.sections.is_empty(), "By Layer");
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.sections.len(), 1, "Undo brings the fill back");
    }

    /// The picture: a plane at z = 0 that clips Top. Top (shaded, looking down on the cut)
    /// shows the red section fill at the centre, not the cylinder's grey inside; Perspective,
    /// which the plane does not clip, draws no section boundary (wireframe: the ring at
    /// z = 0 between the cylinder's isocurves stays empty).
    #[cfg(feature = "exact")]
    #[test]
    fn section_fill_is_drawn_only_where_its_plane_clips() {
        use narwhal_host_chrome::PropField as F;
        let Ok(graphics) = crate::render::Gpu::new(None, crate::render::Gpu::instance()) else {
            eprintln!("no GPU: skipped");
            return;
        };
        let mut a = app();
        typed(&mut a, "Cylinder\n0,0,-2\n2\n4\n");
        typed(&mut a, "ClippingPlane\nViewports=Top\n-5,-5,0\n5,5,0\n");
        let t = a.scene.views.iter().position(|v| v.name == "Top").unwrap();
        let p = a
            .scene
            .views
            .iter()
            .position(|v| v.name == "Perspective")
            .unwrap();
        a.scene.views[t].mode = crate::render::Mode::Shaded;
        a.scene.views[p].mode = crate::render::Mode::Wireframe;
        for k in [t, p] {
            a.scene.views[k]
                .camera
                .zoom_extents([-3.0, -3.0, -3.0], [3.0, 3.0, 3.0]);
        }
        // The pixels in a 7 x 7 window about `q` in view `k`.
        let window = |a: &App, k: usize, q: P3| {
            let (w, h, px, _) = a.scene.render_readback(&graphics, k).unwrap();
            let mut cam = a.scene.views[k].camera;
            cam.x0 = 0.0;
            cam.y0 = 0.0;
            let (x, y) = crate::snap::project(&cam, q).unwrap();
            let mut out = Vec::new();
            for dy in -3i32..=3 {
                for dx in -3i32..=3 {
                    let (i, j) = (x as i32 + dx, y as i32 + dy);
                    assert!(i >= 0 && j >= 0 && (i as u32) < w && (j as u32) < h);
                    let n = ((j as u32 * w + i as u32) * 4) as usize;
                    out.push([px[n] as i32, px[n + 1] as i32, px[n + 2] as i32]);
                }
            }
            out
        };
        // Lit, so darker than pure red; the grey inside has r = g = b.
        let red = |c: [i32; 3]| c[0] > 2 * c[1].max(c[2]) + 40;
        let centre = |a: &App| window(a, t, [0.0, 0.0, 0.0])[24];
        // Between the isocurves (at 0, 90, 180, 270 degrees) on the ring at z = 0.
        let ring = [2.0 * 0.5f64.sqrt(), -2.0 * 0.5f64.sqrt(), 0.0];
        assert!(
            !red(centre(&a)),
            "no style: the cylinder's inside {:?}",
            centre(&a)
        );
        let before = window(&a, p, ring);
        typed(&mut a, "SelNone\nSelClippingPlane\n");
        a.edit_property(F::ClipSection, None);
        a.pick_property(3 + 4);
        a.hud.prop_popup = None;
        typed(&mut a, "SelNone\n");
        assert_eq!(a.scene.doc.sections.len(), 1);
        assert!(red(centre(&a)), "the section fill: {:?}", centre(&a));
        assert_eq!(
            window(&a, p, ring),
            before,
            "Perspective is not clipped: no section boundary there"
        );
    }

    /// The depth point (help: "The custom depth can be adjusted interactively by moving
    /// this point"): a plane in Top with custom depth 1 shows its dotted depth line; a
    /// drag of the point in Front to 3 below the plane sets Depth 3 as ONE Undo step and
    /// the view's second clipping equation follows; Esc abandons a drag.
    #[test]
    fn dragging_the_depth_point_sets_the_depth() {
        let mut a = super::super::tests::four_views();
        a.scene.active = 0;
        typed(
            &mut a,
            "ClippingPlane\nCustomDepth=Yes\nDepth=1\n-5,-5,0\n5,5,0\n",
        );
        typed(&mut a, "SelClippingPlane\n");
        let clip = |a: &App| doc(a).clipping_planes()[0].1.clone();
        assert!(clip(&a).depth_enabled && (clip(&a).depth - 1.0).abs() < 1e-12);
        let p = crate::special::depth_point(&clip(&a)).unwrap();
        assert!(close(p, [0.0, 0.0, -1.0]), "{p:?}");
        // The widget draws the dotted line and the point.
        let crate::document::Geometry::Annotation { lines, .. } =
            crate::special::clipping_plane_widget(&clip(&a))
        else {
            panic!("widget");
        };
        let no_depth = {
            let mut c = clip(&a);
            c.depth_enabled = false;
            let crate::document::Geometry::Annotation { lines, .. } =
                crate::special::clipping_plane_widget(&c)
            else {
                panic!("widget");
            };
            lines.len()
        };
        assert!(lines.len() > no_depth + 2, "{} vs {no_depth}", lines.len());
        let front = a
            .scene
            .views
            .iter()
            .position(|v| v.name == "Front")
            .unwrap();
        let at = |a: &App, p: P3| crate::snap::project(&a.scene.views[front].camera, p).unwrap();
        let u0 = doc(&a).undo_count();
        // Esc abandons.
        let (x, y) = at(&a, [0.0, 0.0, -1.0]);
        a.press_with(x, y, false, false);
        let (mx, my) = at(&a, [0.0, 0.0, -2.0]);
        a.cursor(mx, my);
        assert!(a.clip_depth_drag.is_some(), "{:?}", a.hud.cmd.transcript());
        a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
        assert!(a.clip_depth_drag.is_none(), "Esc abandons the drag");
        a.release(mx, my);
        assert_eq!(doc(&a).undo_count(), u0, "nothing applied");
        // A click on the point (no move) changes nothing.
        a.press_with(x, y, false, false);
        a.release(x, y);
        assert_eq!(doc(&a).undo_count(), u0, "a click is not a drag");
        // A drag to 3 below the plane.
        a.press_with(x, y, false, false);
        assert!(a.clip_depth_drag.is_some(), "{:?}", a.hud.cmd.transcript());
        let (qx, qy) = at(&a, [1.0, 0.0, -3.0]);
        a.cursor(qx, qy);
        a.release(qx, qy);
        assert!((clip(&a).depth - 3.0).abs() < 1e-6, "{}", clip(&a).depth);
        assert_eq!(doc(&a).undo_count(), u0 + 1);
        assert_eq!(a.scene.selected.len(), 1, "the plane stays selected");
        let e = &a.scene.doc.clips[1].equation;
        assert!(
            (e[3] + 3.0).abs() < 1e-6 && (e[2] + 1.0).abs() < 1e-9,
            "{e:?}"
        );
        typed(&mut a, "Undo\n");
        assert!((clip(&a).depth - 1.0).abs() < 1e-12, "one Undo step");
    }

    #[test]
    fn lights_are_added_selected_and_aimed() {
        let mut a = app();
        typed(&mut a, "PointLight\n1,2,3\n");
        // MEASURED order: the target, then the location.
        typed(&mut a, "DirectionalLight\n0,0,0\n0,0,10\n");
        typed(&mut a, "Spotlight\n0,0,0\n3\n0,0,4\n");
        let lights = doc(&a).lights();
        assert_eq!(lights.len(), 3, "{:?}", a.hud.cmd.transcript());
        assert_eq!(lights[0].1.style, LIGHT_POINT);
        assert!(close(lights[0].1.location, [1.0, 2.0, 3.0]));
        assert_eq!(lights[1].1.style, LIGHT_DIRECTIONAL);
        assert!(close(lights[1].1.direction, [0.0, 0.0, -10.0]));
        assert!(close(lights[1].1.location, [0.0, 0.0, 10.0]));
        let spot = &lights[2].1;
        assert_eq!(spot.style, LIGHT_SPOT);
        assert!(close(spot.location, [0.0, 0.0, 4.0]));
        assert!((spot.spot_angle - (3.0f64 / 4.0).atan()).abs() < 1e-12);
        assert_eq!(a.scene.doc.lights.len(), 3, "Rendered sees them");
        // Esc adds nothing.
        typed(&mut a, "PointLight\n\n");
        assert_eq!(doc(&a).lights().len(), 3);
        typed(&mut a, "SelLight\n");
        assert_eq!(a.scene.selected.len(), 3);
        // Properties: what it is and that it is on.
        a.scene.selected = vec![0];
        a.sync();
        let sel = &a.hud.chrome_state.selection[0];
        assert_eq!(sel.type_name, "point light");
        assert!(
            sel.geometry.contains(&("On".into(), "yes".into())),
            "{:?}",
            sel.geometry
        );
        // Move carries the light exactly (the document transform), in one Undo step.
        typed(&mut a, "Move\n0,0,0\n1,0,0\n");
        assert!(close(
            doc(&a).light(lights[0].0).unwrap().location,
            [2.0, 2.0, 3.0]
        ));
        typed(&mut a, "Undo\n");
        assert!(close(
            doc(&a).light(lights[0].0).unwrap().location,
            [1.0, 2.0, 3.0]
        ));
        a.scene.selected.clear();
        // Through the spotlight: the camera sits at the light.
        let spot_id = crate::document::Object {
            id: lights[2].0 .0,
            color: [0; 4],
            geometry: crate::document::Geometry::Point([0.0; 3]),
        }
        .id_string();
        typed(&mut a, &format!("SetViewToSpotlight\n{spot_id}\n"));
        let cam = a.scene.camera();
        assert!(close(cam.eye(), [0.0, 0.0, 4.0]), "{:?}", cam.eye());
        assert!(close(cam.target, [0.0, 0.0, 0.0]));
        // A point light is refused.
        let point_id = crate::document::Object {
            id: lights[0].0 .0,
            color: [0; 4],
            geometry: crate::document::Geometry::Point([0.0; 3]),
        }
        .id_string();
        typed(&mut a, &format!("SetViewToSpotlight\n{point_id}\n\n"));
        assert!(said(&a, "is not a spotlight"));
        // The spotlight follows a moved view in one Undo step; NewSpotlight adds one.
        a.scene.views[a.scene.active].camera.target = [1.0, 1.0, 0.0];
        let eye = a.scene.camera().eye();
        let undo = doc(&a).undo_count();
        typed(&mut a, &format!("SetSpotlightToView\n{spot_id}\n"));
        let l = doc(&a).light(lights[2].0).unwrap();
        assert!(close(l.location, eye), "{:?} {eye:?}", l.location);
        assert_eq!(doc(&a).undo_count(), undo + 1);
        typed(&mut a, "SetSpotlightToView\nNewSpotlight\n\n");
        assert_eq!(doc(&a).lights().len(), 4, "{:?}", a.hud.cmd.transcript());
        typed(&mut a, "Undo\nUndo\n");
        assert!(close(
            doc(&a).light(lights[2].0).unwrap().location,
            [0.0, 0.0, 4.0]
        ));
    }

    /// LinearLight: its start and end, as one exact linear light in one Undo step.
    #[test]
    fn a_linear_light_runs_from_its_start_to_its_end() {
        let mut a = app();
        typed(&mut a, "LinearLight\n1,2,3\n1,2,3\n");
        assert!(said(&a, "pick a different end"));
        assert!(doc(&a).lights().is_empty());
        typed(&mut a, "1,6,3\n");
        let lights = doc(&a).lights();
        assert_eq!(lights.len(), 1, "{:?}", a.hud.cmd.transcript());
        let (id, l) = &lights[0];
        assert_eq!(l.style, LIGHT_LINEAR);
        assert!(l.on && l.color[..3] == [255; 3] && l.intensity == 1.0);
        assert!(close(l.location, [1.0, 2.0, 3.0]) && close(l.length, [0.0, 4.0, 0.0]));
        assert_eq!(doc(&a).undo_count(), 1);
        // Rendered: a point light at the middle.
        assert_eq!(a.scene.doc.lights.len(), 1);
        assert!(close(a.scene.doc.lights[0].location, [1.0, 4.0, 3.0]));
        // Properties: its length, no direction.
        typed(&mut a, "SelLight\n");
        a.sync();
        let sel = &a.hud.chrome_state.selection[0];
        assert_eq!(sel.type_name, "linear light");
        let row = |k: &str| sel.geometry.iter().find(|r| r.0 == k).map(|r| r.1.clone());
        assert_eq!(row("Length").as_deref(), Some("4"));
        assert_eq!((row("Direction"), row("Width")), (None, None));
        // Rotate carries the line exactly.
        typed(&mut a, "Rotate\n1,2,3\n90\n");
        let l = doc(&a).light(*id).unwrap();
        assert!(close(l.location, [1.0, 2.0, 3.0]), "{l:?}");
        assert!(close(l.length, [-4.0, 0.0, 0.0]), "{l:?}");
        typed(&mut a, "Undo\nUndo\n");
        assert!(doc(&a).lights().is_empty());
    }

    /// RectangularLight: a corner, the length and the width (picked or typed); without a
    /// target it shines square to the rectangle, away from the viewer.
    #[test]
    fn a_rectangular_light_shines_away_from_the_viewer() {
        let mut a = app();
        typed(&mut a, "RectangularLight\n1,1,5\n1,1,5\n");
        assert!(said(&a, "needs a length"));
        typed(&mut a, "5,1,5\n9,1,5\n");
        assert!(said(&a, "needs a width"));
        assert!(doc(&a).lights().is_empty());
        // The width is square to the length: the point's 3 along it is left out.
        typed(&mut a, "4,3,5\n");
        let lights = doc(&a).lights();
        assert_eq!(lights.len(), 1, "{:?}", a.hud.cmd.transcript());
        let (id, l) = &lights[0];
        assert_eq!(l.style, LIGHT_RECTANGULAR);
        assert!(close(l.location, [1.0, 1.0, 5.0]) && close(l.length, [4.0, 0.0, 0.0]));
        assert!(close(l.width, [0.0, 2.0, 0.0]), "{l:?}");
        assert!(close(l.direction, [0.0, 0.0, -4.0]), "{l:?}");
        assert!(close(a.scene.doc.lights[0].location, [3.0, 2.0, 5.0]));
        assert_eq!(doc(&a).undo_count(), 1);
        typed(&mut a, "SelLight\n");
        a.sync();
        let sel = &a.hud.chrome_state.selection[0];
        assert_eq!(sel.type_name, "rectangular light");
        for (k, v) in [("Length", "4"), ("Width", "2")] {
            assert!(
                sel.geometry.contains(&(k.into(), v.into())),
                "{:?}",
                sel.geometry
            );
        }
        // Rotate turns both sides.
        typed(&mut a, "Rotate\n1,1,5\n90\n");
        let l = doc(&a).light(*id).unwrap();
        assert!(close(l.length, [0.0, 4.0, 0.0]) && close(l.width, [-2.0, 0.0, 0.0]));
        typed(&mut a, "Undo\nUndo\n");
        assert!(doc(&a).lights().is_empty());
        // Typed sizes, and the other way round: still away from the viewer.
        a.scene.selected.clear();
        typed(&mut a, "RectangularLight\n0,0,0\n-1\n");
        assert!(said(&a, "type a positive length"));
        typed(&mut a, "3\n0\n");
        assert!(said(&a, "type a positive width"));
        typed(&mut a, "2\nRectangularLight\n0,0,0\n3,0,0\n0,-2,0\n");
        let lights = doc(&a).lights();
        assert_eq!(lights.len(), 2, "{:?}", a.hud.cmd.transcript());
        assert!(close(lights[0].1.length, [3.0, 0.0, 0.0]));
        assert!(close(lights[0].1.width, [0.0, 2.0, 0.0]));
        assert!(close(lights[1].1.width, [0.0, -2.0, 0.0]));
        for (_, l) in &lights {
            assert!(close(l.direction, [0.0, 0.0, -3.0]), "{l:?}");
        }
    }

    /// `Target` aims the light from the middle of its rectangle, for one run.
    #[test]
    fn a_rectangular_light_is_aimed_at_its_target() {
        let mut a = app();
        typed(&mut a, "RectangularLight\nTarget\n");
        assert!(a.prompt().starts_with("Light target"), "{}", a.prompt());
        typed(&mut a, "10,1,0\n0,0,0\n4,0,0\n0,2,0\n");
        assert!(said(&a, "the target lies in the plane"));
        assert!(doc(&a).lights().is_empty());
        typed(&mut a, "0,0,2\n");
        let lights = doc(&a).lights();
        assert_eq!(lights.len(), 1, "{:?}", a.hud.cmd.transcript());
        // From the middle (2,0,1) to the target.
        assert!(close(lights[0].1.direction, [8.0, 1.0, -1.0]));
        typed(&mut a, "RectangularLight\n0,0,0\n4,0,0\n0,2,0\n");
        let l = doc(&a).lights().pop().unwrap().1;
        assert!(close(l.direction, [0.0, 0.0, -4.0]), "one run only: {l:?}");
    }

    /// A rectangle seen from its edge shines to the CPlane's -Z side; a length along the
    /// CPlane Z still takes a typed width.
    #[test]
    fn an_edge_on_rectangle_and_an_upright_length() {
        let world = [[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        for w in [[0.0, 2.0, 0.0], [0.0, -2.0, 0.0]] {
            let l = rectangular_light([0.0; 3], [3.0, 0.0, 0.0], w, None, world, [0.0, 1.0, 0.0])
                .unwrap();
            assert!(close(l.direction, [0.0, 0.0, -3.0]), "{l:?}");
        }
        let mut a = app();
        typed(&mut a, "RectangularLight\n0,0,0\n0,0,3\n2\n");
        let l = doc(&a).lights().pop().expect("a light").1;
        assert!(close(l.length, [0.0, 0.0, 3.0]) && close(l.width, [2.0, 0.0, 0.0]));
    }

    /// The outline drawn while picking is the light's own rectangle.
    #[test]
    fn the_outline_follows_the_cursor() {
        let mut a = app();
        typed(&mut a, "RectangularLight\n");
        assert!(a.light_preview([1.0; 3]).is_none());
        typed(&mut a, "0,0,0\n");
        assert_eq!(
            a.light_preview([4.0, 0.0, 0.0]),
            Some(vec![vec![[0.0; 3], [4.0, 0.0, 0.0]]])
        );
        typed(&mut a, "4,0,0\n");
        let w = a.command_curve_preview([1.0, 2.0, 0.0]).unwrap();
        assert_eq!(w[0].len(), 5);
        assert!(close(w[0][2], [4.0, 2.0, 0.0]) && close(w[0][3], [0.0, 2.0, 0.0]));
        assert!(doc(&a).lights().is_empty());
    }
}
