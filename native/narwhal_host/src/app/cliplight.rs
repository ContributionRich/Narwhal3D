// SPDX-License-Identifier: GPL-3.0-or-later
//! Clipping plane and light commands (#1772-#1774, #1777, #1803-#1807): ClippingPlane,
//! DisableClippingPlane, SelClippingPlane, SelLight, PointLight, DirectionalLight,
//! Spotlight, SetViewToSpotlight and SetSpotlightToView. The objects are host_document's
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
//! OURS (flagged):
//! * ClippingPlane's rectangle lies in the active CPlane with its normal the CPlane Z, so
//!   a plane drawn in Front clips what is in front of it; `Viewports=` takes `All` (the
//!   default), `Active` or view names separated by commas. Its 3Point, EdgeMidpoint,
//!   Vertical, Center and AroundCurve options are not implemented yet and say so.
//! * PointLight: a location. DirectionalLight: where the light comes from, then where it
//!   shines to. Spotlight: the centre of the cone's base, its radius (a point or a typed
//!   number), then the light's location (the cone's apex). New lights are white, on, at
//!   full intensity.
//! * SetViewToSpotlight makes the active view perspective with the cone filling the
//!   shorter side of the view (half angle = the spot angle).
use super::step_cmds::{Ask, State, Sticky};
use super::{App, Changed};
use crate::tess::P3;
use narwhal_host_document as hd;
use narwhal_host_document::display::{
    ClippingPlane, Light, LIGHT_DIRECTIONAL, LIGHT_POINT, LIGHT_SPOT,
};

/// The stepped commands (run in `step_cmds`).
pub(super) const STEPPED: &[&str] = &[
    "ClippingPlane",
    "DisableClippingPlane",
    "PointLight",
    "DirectionalLight",
    "Spotlight",
    "SetViewToSpotlight",
    "SetSpotlightToView",
];

/// Every command here.
#[cfg(test)]
pub(super) const NAMES: &[&str] = &[
    "ClippingPlane",
    "DisableClippingPlane",
    "SelClippingPlane",
    "SelLight",
    "PointLight",
    "DirectionalLight",
    "Spotlight",
    "SetViewToSpotlight",
    "SetSpotlightToView",
];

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

pub(super) fn first_ask(name: &str) -> Ask {
    match name {
        "SetViewToSpotlight" | "SetSpotlightToView" => Ask::Light,
        _ => Ask::Special(0),
    }
}

pub(super) fn prompt(name: &str, st: &State, s: &Sticky) -> String {
    let k = match st.ask {
        Ask::Special(k) => k,
        _ if name == "SetSpotlightToView" => {
            return "Select a spotlight ( NewSpotlight )".into();
        }
        _ => return "Select a spotlight".into(),
    };
    match (name, k) {
        ("ClippingPlane", 0) => format!(
            "First corner of clipping plane ( Viewports={}  3Point  EdgeMidpoint  Vertical  \
             Center  AroundCurve  CustomDepth )",
            s.clip_views.word()
        ),
        ("ClippingPlane", _) => "Other corner".into(),
        ("PointLight", _) => "Light location".into(),
        ("DirectionalLight", 0) => "Light location (where the light comes from)".into(),
        ("DirectionalLight", _) => "Light target (where it shines to)".into(),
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
            for o in [
                "3Point",
                "EdgeMidpoint",
                "Vertical",
                "Center",
                "AroundCurve",
                "CustomDepth",
                "Depth",
            ] {
                if key.eq_ignore_ascii_case(o) {
                    return Err(format!("ClippingPlane: {o} is not implemented yet"));
                }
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
    })
}

impl App {
    fn special_state(&mut self) -> Option<(&'static str, &mut State)> {
        let r = self.shapec.as_mut()?;
        Some((r.name, &mut r.step))
    }

    /// Commands that run at once (the selections, DisableClippingPlane with a selection).
    pub(super) fn cliplight_begin(&mut self, name: &str, picked: &[String]) -> Option<Changed> {
        match name {
            "SelClippingPlane" | "SelLight" => Some(self.select_specials(name)),
            "DisableClippingPlane" if !picked.is_empty() => {
                Some(self.disable_clipping_planes(picked.to_vec()))
            }
            // One preselected object: taken as the spotlight.
            "SetViewToSpotlight" | "SetSpotlightToView" if picked.len() == 1 => {
                let name: &'static str = if name == "SetViewToSpotlight" {
                    "SetViewToSpotlight"
                } else {
                    "SetSpotlightToView"
                };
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
        let clip = name == "SelClippingPlane";
        let mut added = 0;
        for (k, o) in self.scene.doc.objects.iter().enumerate() {
            let id = hd::Id(o.id);
            let hit = if clip {
                a.doc.clipping_plane(id).is_some()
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
        let msg = if added == 0 {
            format!("{name}: no {what}s to select")
        } else {
            format!("{added} {what}{s} added to selection")
        };
        let c = self.shapec_end(msg, false);
        Changed { redraw: true, ..c }
    }

    /// Commits one Undo record replacing or adding objects; refreshes the display.
    fn special_commit(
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

    fn special_done(&mut self, name: &str, made: Result<usize, String>, what: &str) -> Changed {
        match made {
            Ok(0) => self.shapec_end(format!("{name}: nothing changed"), false),
            Ok(_) => {
                self.scene.selected.clear();
                self.shapec_end(what.to_string(), true)
            }
            Err(e) => self.shapec_end(format!("{name}: {e}; nothing changed"), false),
        }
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

    /// A number typed at a step (Spotlight's radius); `None`: not handled here.
    pub(super) fn cliplight_input(&mut self, word: &str) -> Option<Changed> {
        let (name, st) = self.special_state()?;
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
        let (name, st) = self.special_state().expect("running");
        st.points.push(p);
        let k = st.points.len();
        let pts = st.points.clone();
        match (name, k) {
            ("ClippingPlane", 2) => {
                let Some(mut c) = rectangle(pts[0], pts[1], cplane) else {
                    let st = self.special_state().expect("running").1;
                    st.points.pop();
                    return self.step_say(
                        "ClippingPlane: those corners make no rectangle; pick another".into(),
                    );
                };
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
                let d = sub(pts[1], pts[0]);
                if len(d) < 1e-12 {
                    let st = self.special_state().expect("running").1;
                    st.points.pop();
                    return self.step_say("DirectionalLight: pick a different target".into());
                }
                let l = new_light(LIGHT_DIRECTIONAL, pts[0], d, 0.0);
                self.add_light_done("DirectionalLight", l, "directional")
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
        let cam = &mut self.scene.views[k].camera;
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
            return self.shapec_end(
                "SetViewToSpotlight: the light has no direction".into(),
                false,
            );
        };
        cam.parallel = false;
        cam.rotation = q;
        cam.distance = len(l.direction);
        cam.target = [
            l.location[0] + l.direction[0],
            l.location[1] + l.direction[1],
            l.location[2] + l.direction[2],
        ];
        let half = l.spot_angle.to_degrees();
        if half > 0.0 && half < 89.0 {
            cam.set_half_angle_deg(half);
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
        // Esc adds nothing; an unimplemented option says so.
        typed(&mut a, "ClippingPlane\n0,0,0\n\n");
        assert!(doc(&a).clipping_planes().is_empty());
        typed(&mut a, "ClippingPlane\n3Point\n\n");
        assert!(said(&a, "3Point is not implemented yet"));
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

    #[test]
    fn lights_are_added_selected_and_aimed() {
        let mut a = app();
        typed(&mut a, "PointLight\n1,2,3\n");
        typed(&mut a, "DirectionalLight\n0,0,10\n0,0,0\n");
        typed(&mut a, "Spotlight\n0,0,0\n3\n0,0,4\n");
        let lights = doc(&a).lights();
        assert_eq!(lights.len(), 3, "{:?}", a.hud.cmd.transcript());
        assert_eq!(lights[0].1.style, LIGHT_POINT);
        assert!(close(lights[0].1.location, [1.0, 2.0, 3.0]));
        assert_eq!(lights[1].1.style, LIGHT_DIRECTIONAL);
        assert!(close(lights[1].1.direction, [0.0, 0.0, -10.0]));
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
}
