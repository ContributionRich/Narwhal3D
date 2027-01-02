// SPDX-License-Identifier: GPL-3.0-or-later
//! EditLightByLooking (#1972) and EditLightByHighlight (#99): two steps of `cliplight`'s
//! stepped commands that move a light already in the document. Each is ONE Undo record of
//! the light; a run that changes nothing records none.
//!
//! EditLightByLooking, as #1972 asks: the active view looks through the picked spotlight
//! (the camera at the light, along its direction). Navigating that view moves the light;
//! Enter keeps it, and the view goes back to what it was, however the command ends.
//! OURS (flagged):
//! * the view also takes the cone's angle while it looks through the light; the light's
//!   own angle never changes, nor does the lens the view had before;
//! * the light follows the view when Enter is pressed: location = eye, direction = eye to
//!   target (as SetSpotlightToView), so zooming moves it along its direction;
//! * the navigation in between is no UndoView entry, since the view returns;
//! * a locked view is refused: it could not be navigated.
//!
//! EditLightByHighlight: a light, then a point of a surface, solid or mesh. The light goes
//! to where that point mirrors it into the eye. OURS (flagged; #99 names only the command):
//! * it keeps its distance to the point, a spot or directional light keeps the length of
//!   its direction and is turned to shine at the point, a point light only moves;
//! * the point is the first shown face on the line of sight (clipping planes count, what
//!   they hide is not there); object snaps are not used, as they could leave the face;
//! * the side toward the viewer mirrors; a mesh mirrors with the picked face's own normal;
//! * a typed point is taken when the active view sees a face there (model tolerance).
use super::step_cmds::Ask;
use super::step_geom::{ray_hit, unit};
use super::{App, Changed};
use crate::document::Geometry;
use crate::tess::P3;
use narwhal_host_document as hd;
use narwhal_host_document::display::{
    Light, LIGHT_DIRECTIONAL, LIGHT_LINEAR, LIGHT_POINT, LIGHT_RECTANGULAR, LIGHT_SPOT,
};

pub(super) const LOOKING: &str = "EditLightByLooking";
pub(super) const HIGHLIGHT: &str = "EditLightByHighlight";

/// A spotlight the view looks through, and how the view was before.
#[derive(Clone, Debug)]
pub(super) struct Look {
    light: hd::Id,
    before: super::viewhist::ViewMark,
    /// The view at the light, before any navigation.
    through: crate::camera::Camera,
}

/// A face on the line of sight: how far, where, and its unit normal (either side).
#[derive(Clone, Copy, Debug)]
struct Shown {
    t: f64,
    point: P3,
    normal: P3,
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
/// The point of the ray `o + t d`.
fn along(o: P3, d: P3, t: f64) -> P3 {
    [0, 1, 2].map(|i| o[i] + t * d[i])
}

/// The light that `at` (unit normal `n`, either side) mirrors into an eye it sees along the
/// unit `d`: `light` at its own distance, shining at `at`. `None`: it stands at `at`.
pub(super) fn mirrored(light: &Light, at: P3, n: P3, d: P3) -> Option<Light> {
    let far = len(sub(light.location, at));
    if far <= 1e-12 * (1.0 + len(at)) {
        return None;
    }
    // Toward the light: the way to the eye, -d, mirrored about the normal (both sides of
    // the normal give the same).
    let k = 2.0 * dot(n, d);
    let to = unit([0, 1, 2].map(|i| d[i] - k * n[i]))?;
    let mut l = light.clone();
    l.location = along(at, to, far);
    if l.style != LIGHT_POINT {
        let size = len(l.direction);
        l.direction = to.map(|c| -c * size);
    }
    Some(l)
}

pub(super) fn prompt(name: &str, ask: &Ask) -> String {
    match ask {
        Ask::Look => "Navigate the view to move the light. Press Enter when done".into(),
        Ask::Highlight => "Point on a face for the highlight".into(),
        _ if name == LOOKING => "Select a spotlight".into(),
        _ => "Select a light".into(),
    }
}

/// Options of the reference application these commands do not have yet.
pub(super) fn option(name: &str, word: &str) -> Result<bool, String> {
    let key = word.split_once('=').map_or(word, |(k, _)| k).trim();
    let known: &[&str] = if name == LOOKING {
        &["NewSpotlight"]
    } else {
        &["NewLight", "Type"]
    };
    match known.iter().find(|k| k.eq_ignore_ascii_case(key)) {
        Some(k) => Err(format!("{name}: {k} is not implemented yet")),
        None => Ok(false),
    }
}

impl App {
    /// The light picked for either command: the next step, or why not.
    pub(super) fn edit_light_picked(&mut self, name: &'static str, id: hd::Id) -> Changed {
        let label = self.label_of(id);
        let light = self
            .history
            .authority
            .as_ref()
            .and_then(|a| a.doc.light(id));
        let no = |why: &str| format!("{name}: '{label}' is {why}");
        let Some(l) = light else {
            return self.step_say(no("not a light"));
        };
        if self.scene.doc.locked.contains(&id.0) {
            return self.step_say(no("locked"));
        }
        let looking = name == LOOKING;
        match l.style {
            LIGHT_SPOT => {}
            LIGHT_LINEAR | LIGHT_RECTANGULAR => {
                let kind = l.kind_name();
                return self.step_say(no(&format!("a {kind}; that is not implemented yet")));
            }
            LIGHT_POINT | LIGHT_DIRECTIONAL if !looking => {}
            _ if looking => return self.step_say(no("not a spotlight")),
            _ => {
                let kind = l.kind_name();
                return self.step_say(no(&format!(
                    "a {kind} of another kind; that is not implemented yet"
                )));
            }
        }
        self.scene.selected.clear();
        if looking {
            return self.look_through(id, &l);
        }
        if let Some(r) = self.shapec.as_mut() {
            r.step.edit_light = Some(id);
            r.step.ask = Ask::Highlight;
        }
        self.step_say(String::new())
    }

    fn look_through(&mut self, id: hd::Id, l: &Light) -> Changed {
        let k = self.scene.active;
        if self.scene.views[k].locked {
            return self.shapec_end(
                format!("{LOOKING}: the view is locked; unlock it first"),
                false,
            );
        }
        let before = self.view_mark(k);
        let cam = &mut self.scene.views[k].camera;
        if !super::cliplight::look_through(cam, l) {
            return self.shapec_end(format!("{LOOKING}: the light has no direction"), false);
        }
        let through = *cam;
        if let Some(r) = self.shapec.as_mut() {
            r.step.look = Some(Look {
                light: id,
                before,
                through,
            });
            r.step.ask = Ask::Look;
        }
        self.step_say(String::new())
    }

    pub(super) fn looks_through_light(&self) -> bool {
        self.shapec.as_ref().is_some_and(|r| r.step.look.is_some())
    }

    /// The view goes back from a light it looked through (every end of the command).
    pub(super) fn look_back(&mut self) {
        if let Some(l) = self.shapec.as_mut().and_then(|r| r.step.look.take()) {
            self.view_return(&l.before);
        }
    }

    /// Enter while the view looks through the light: the light follows it.
    pub(super) fn look_done(&mut self) -> Changed {
        let Some(look) = self.shapec.as_ref().and_then(|r| r.step.look.clone()) else {
            return Changed::default();
        };
        let Some(cam) = self.view_of_mark(&look.before).map(|v| v.camera) else {
            return self.shapec_end(format!("{LOOKING}: the view was closed"), false);
        };
        if super::viewhist::same_view(&cam, &look.through) {
            return self.special_done(LOOKING, Ok(0), "");
        }
        let eye = cam.eye();
        let made = self.special_commit(LOOKING, |t, _| {
            set_light(t, look.light, |l| {
                l.location = eye;
                l.direction = sub(cam.target, eye);
            })
        });
        self.special_done(LOOKING, made, "EditLightByLooking: the light moved")
    }

    /// A click for the highlight.
    pub(super) fn highlight_click(&mut self, x: f64, y: f64) -> Changed {
        let Some(k) = self.scene.view_at(x, y) else {
            return Changed::default();
        };
        let (o, d) = self.scene.views[k].camera.ray(x, y);
        match self.shown_face(k, o, d) {
            Ok(Some(s)) => self.highlight_at(s.point, s.normal, d),
            Ok(None) => self.step_say(format!("{HIGHLIGHT}: no face there; pick a point on one")),
            Err(e) => self.step_say(format!("{HIGHLIGHT}: {e}")),
        }
    }

    /// A typed point for the highlight: where the active view sees a face.
    pub(super) fn highlight_typed(&mut self, p: P3) -> Changed {
        let k = self.scene.active;
        let (o, d) = self.scene.views[k].camera.ray_to(p);
        let tol = self.model_tolerance();
        match self.shown_face(k, o, d) {
            Ok(Some(s)) if len(sub(s.point, p)) <= tol => self.highlight_at(s.point, s.normal, d),
            Ok(_) => self.step_say(format!(
                "{HIGHLIGHT}: the active view sees no face at that point"
            )),
            Err(e) => self.step_say(format!("{HIGHLIGHT}: {e}")),
        }
    }

    fn highlight_at(&mut self, at: P3, n: P3, d: P3) -> Changed {
        let Some(id) = self.shapec.as_ref().and_then(|r| r.step.edit_light) else {
            return Changed::default();
        };
        let old = self
            .history
            .authority
            .as_ref()
            .and_then(|a| a.doc.light(id));
        let Some(new) = old.as_ref().map(|l| mirrored(l, at, n, d)) else {
            return self.special_done(HIGHLIGHT, Err(GONE.into()), "");
        };
        let Some(new) = new else {
            return self.step_say(format!(
                "{HIGHLIGHT}: the light is at that point, so it has no distance to keep; pick another"
            ));
        };
        let made = self.special_commit(HIGHLIGHT, |t, _| {
            set_light(t, id, |l| {
                l.location = new.location;
                l.direction = new.direction;
            })
        });
        self.special_done(HIGHLIGHT, made, "EditLightByHighlight: the light moved")
    }

    /// The first face view `k` shows on the ray `o + t d` (`d` unit). Surfaces and meshes
    /// are met exactly; a solid's drawn triangle finds the face, and the exact face gives
    /// the point and the normal.
    fn shown_face(&self, k: usize, o: P3, d: P3) -> Result<Option<Shown>, String> {
        let doc = &self.scene.doc;
        let clips: Vec<_> = crate::special::clips_of_view(doc, k).collect();
        let mut best: Option<(Shown, Option<&crate::exact::Source>)> = None;
        let mut block = f64::INFINITY;
        for (at, ob) in doc.objects.iter().enumerate() {
            let hidden = |p: P3| {
                clips.iter().any(|c| {
                    let e = c.equation;
                    e[0] * p[0] + e[1] * p[1] + e[2] * p[2] + e[3] > 0.0
                        && !c.spares.contains(&ob.id)
                })
            };
            let triangle = |v: [P3; 3]| -> Option<Shown> {
                let t = crate::pick::ray_triangle(o, d, v[0], v[1], v[2])?;
                let (a, b) = (sub(v[1], v[0]), sub(v[2], v[0]));
                let normal = unit([
                    a[1] * b[2] - a[2] * b[1],
                    a[2] * b[0] - a[0] * b[2],
                    a[0] * b[1] - a[1] * b[0],
                ])?;
                let point = along(o, d, t);
                (!hidden(point)).then_some(Shown { t, point, normal })
            };
            let nearer = |a: &Shown, b: &Shown| a.t.total_cmp(&b.t);
            let mut source = None;
            let hit = match &ob.geometry {
                Geometry::Brep { faces, .. } => faces
                    .iter()
                    .filter_map(|f| {
                        // Past a hit a clipping plane hides, the next one.
                        let mut from = 0.0;
                        loop {
                            let h = ray_hit(f, o, d, from)?;
                            if !hidden(h.point) {
                                return Some(Shown {
                                    t: h.t,
                                    point: h.point,
                                    normal: h.normal,
                                });
                            }
                            from = h.t + 1e-9 * (1.0 + h.t.abs());
                        }
                    })
                    .min_by(nearer),
                Geometry::Mesh {
                    vertices,
                    triangles,
                } => triangles
                    .iter()
                    .filter_map(|t| triangle(t.map(|i| vertices[i as usize])))
                    .min_by(nearer),
                Geometry::Solid(s) => {
                    source = Some(s);
                    self.scene.exact.get(&ob.id).and_then(|shown| {
                        shown
                            .faces
                            .iter()
                            .flat_map(|f| f.triangles.iter().map(move |t| (f, t)))
                            .filter_map(|(f, t)| triangle(t.map(|i| f.vertices[i as usize])))
                            .min_by(nearer)
                    })
                }
                Geometry::Instance(_) => {
                    let s = &self.scene.shaded;
                    let hit = s
                        .triangles
                        .iter()
                        .zip(&s.owner)
                        .filter(|(_, w)| **w as usize == at)
                        .filter_map(|(t, _)| triangle(t.map(|i| s.positions[i as usize])))
                        .min_by(nearer);
                    block = hit.map_or(block, |h| block.min(h.t));
                    None
                }
                _ => None,
            };
            if let Some(h) = hit {
                if best.as_ref().is_none_or(|(b, _)| h.t < b.t) {
                    best = Some((h, source));
                }
            }
        }
        if block < best.as_ref().map_or(f64::INFINITY, |(b, _)| b.t) {
            return Err("a block is not implemented yet".into());
        }
        match best {
            Some((h, Some(s))) => solid_point(s, h, o, d).map(Some),
            other => Ok(other.map(|(h, _)| h)),
        }
    }
}

const GONE: &str = "the light is no longer in the document";

fn set_light(
    t: &mut hd::Transaction,
    id: hd::Id,
    change: impl FnOnce(&mut Light),
) -> Result<usize, String> {
    let doc = t.document();
    let old = doc.light(id).ok_or(GONE)?;
    let mut l = old.clone();
    change(&mut l);
    if l == old {
        return Ok(0);
    }
    let o = doc
        .object_with_light(id, &l)
        .map_err(|e| e.message().to_string())?;
    t.replace_object(o).map_err(|e| e.message().to_string())?;
    Ok(1)
}

/// Where the ray meets the exact solid near its drawn hit: the nearest point of the solid,
/// then where the ray meets the plane that touches it there, until both are one point.
fn solid_point(source: &crate::exact::Source, drawn: Shown, o: P3, d: P3) -> Result<Shown, String> {
    let bytes = crate::exact::brep_bytes(source)?;
    let mut p = drawn.point;
    for _ in 0..40 {
        let Some([foot, _, _, n]) = crate::exact::nearest_face_frame(&bytes, p)? else {
            break;
        };
        if len(sub(foot, p)) <= 1e-10 * (1.0 + len(p)) {
            let normal = unit(n).ok_or("the face has no normal there")?;
            return Ok(Shown {
                t: dot(sub(p, o), d),
                point: p,
                normal,
            });
        }
        let slope = dot(n, d);
        if slope.abs() < 1e-9 {
            break;
        }
        p = along(o, d, dot(n, sub(foot, o)) / slope);
    }
    Err("the line of sight only grazes the solid there; pick another point".into())
}
