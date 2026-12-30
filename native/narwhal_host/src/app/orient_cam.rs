// SPDX-License-Identifier: GPL-3.0-or-later
//! OrientCameraToSrf (#1590): the active view looks straight at a surface along its exact
//! normal at a picked point. Run by `viewport_cmds` (its `Running::Orient`), so it is a
//! view change only: the document is not touched and `UndoView` takes it back.
//!
//! MEASURED (help): select a surface, pick a point on it; options Flip (reverse the
//! direction) and SetConstructionPlane (the view's CPlane follows the new view).
//! OURS (flagged): the target becomes the picked point and the eye moves onto the exact
//! surface normal there: a solid's outward normal (OCCT, trim-aware nearest face); a
//! surface's on the side the view looked from (its stored orientation is not on the
//! display face); Flip the other side at the view's
//! distance; screen up is the old up made square to the normal (world Z, then world Y,
//! when the old up is along it); a typed point casts the view ray through it; the CPlane
//! is (point, screen right, screen up, toward the eye); InfinitePlane is not implemented
//! yet; the picked surface is the first face the cursor ray meets (exact `ray_hit`).
use super::step_geom::{ray_hit, unit, Hit};
use super::viewport_cmds::Running;
use super::{App, Changed};
use crate::document::{Face, Geometry};
use crate::tess::P3;

const NAME: &str = "OrientCameraToSrf";

/// The command's state: its options and, after the first pick, the surface.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Orient {
    flip: bool,
    set_cplane: bool,
    surface: Option<[u8; 16]>,
}

fn cross(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn yn(b: bool) -> &'static str {
    if b {
        "Yes"
    } else {
        "No"
    }
}

/// The camera frame (right, up, toward the eye) looking along `-back`, up near `up0`.
pub(super) fn frame(back: P3, up0: P3) -> Option<(P3, P3)> {
    let square = |u: P3| unit(cross(u, back)).map(|right| (right, cross(back, right)));
    square(up0)
        .filter(|(r, _)| r.iter().all(|c| c.is_finite()))
        .or_else(|| square([0.0, 0.0, 1.0]))
        .or_else(|| square([0.0, 1.0, 0.0]))
}

impl App {
    pub(super) fn orient_prompt(&self, o: Orient) -> String {
        let opts = format!(
            "( Flip={}  SetConstructionPlane={}  InfinitePlane )",
            yn(o.flip),
            yn(o.set_cplane)
        );
        match o.surface {
            None => format!("Select surface to orient the camera to {opts}:"),
            Some(_) => format!("Pick a point on the surface to aim the camera at {opts}:"),
        }
    }

    fn orient_ask(&mut self, o: Orient) -> Changed {
        self.vpc = Some(Running::Orient(o));
        let text = self.orient_prompt(o);
        self.post_ask(text);
        self.sync();
        Changed {
            redraw: true,
            ..Default::default()
        }
    }

    fn orient_say(&mut self, o: Orient, msg: String) -> Changed {
        self.hud.cmd.message(msg);
        self.orient_ask(o)
    }

    /// The faces of the unlocked surfaces and polysurfaces, by object.
    fn orient_faces(&self, only: Option<[u8; 16]>) -> Vec<([u8; 16], &Face)> {
        let doc = &self.scene.doc;
        doc.objects
            .iter()
            .filter(|o| only.is_none_or(|k| k == o.id) && !doc.locked.contains(&o.id))
            .filter_map(|o| match &o.geometry {
                Geometry::Brep { faces, .. } => Some(faces.iter().map(move |f| (o.id, f))),
                _ => None,
            })
            .flatten()
            .collect()
    }

    /// The nearest exact hit of the ray `(o, d)` beyond `t_min` on the surfaces.
    fn orient_hit(
        &self,
        only: Option<[u8; 16]>,
        o: P3,
        d: P3,
        t_min: f64,
    ) -> Option<([u8; 16], Hit)> {
        self.orient_faces(only)
            .into_iter()
            .filter_map(|(id, f)| ray_hit(f, o, d, t_min).map(|h| (id, h)))
            .min_by(|a, b| a.1.t.total_cmp(&b.1.t))
    }

    /// The exact solid `id`, if it is one.
    fn orient_solid(&self, id: [u8; 16]) -> Option<&crate::exact::Source> {
        self.scene
            .doc
            .objects
            .iter()
            .find(|o| o.id == id)
            .and_then(|o| match &o.geometry {
                Geometry::Solid(s) if !self.scene.doc.locked.contains(&id) => Some(s),
                _ => None,
            })
    }

    /// On the exact solid `id`, the face point nearest `p` with its outward normal
    /// (trim-aware, `exact::nearest_face_frame`).
    fn orient_solid_at(&self, id: [u8; 16], p: P3) -> Option<Hit> {
        let bytes = crate::exact::brep_bytes(self.orient_solid(id)?).ok()?;
        let [foot, _, _, n] = crate::exact::nearest_face_frame(&bytes, p).ok()??;
        Some(Hit {
            t: 0.0,
            point: foot,
            normal: unit(n)?,
        })
    }

    /// The exact solid face under window pixel (x, y): its ray parameter, object and
    /// exact point and outward normal (the drawn triangle finds it; the exact face gives
    /// the point and normal).
    fn orient_solid_ray(
        &self,
        only: Option<[u8; 16]>,
        x: f64,
        y: f64,
        o: P3,
        d: P3,
    ) -> Option<(f64, [u8; 16], Hit)> {
        let (name, _, tri) = self.face_hit(x, y)?;
        let id = self
            .scene
            .doc
            .objects
            .iter()
            .find(|ob| ob.id_string() == name)?
            .id;
        if only.is_some_and(|k| k != id) {
            return None;
        }
        let (_, t) = narwhal_pure_core::mesh_edit::ray_face(&tri, &[[0, 1, 2, 2]], o, d)?;
        let near = [0, 1, 2].map(|k| o[k] + t * d[k]);
        Some((t, id, self.orient_solid_at(id, near)?))
    }

    pub(super) fn orient_press(&mut self, o: Orient, x: f64, y: f64) -> Changed {
        self.hud.cmd.clear();
        let Some((origin, dir)) = self.view_camera(x, y).map(|c| c.ray(x, y)) else {
            return self.orient_ask(o);
        };
        let brep = self
            .orient_hit(o.surface, origin, dir, 0.0)
            .map(|(id, h)| (h.t, id, h, false));
        let solid = self
            .orient_solid_ray(o.surface, x, y, origin, dir)
            .map(|(t, id, h)| (t, id, h, true));
        let best = brep
            .into_iter()
            .chain(solid)
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, id, h, out)| (id, (h, out)));
        match (o.surface, best) {
            (None, Some((id, _))) => self.orient_ask(Orient {
                surface: Some(id),
                ..o
            }),
            (None, None) => self.orient_say(o, format!("{NAME}: no surface there")),
            (Some(_), Some((_, (hit, outward)))) => self.orient_to(o, hit, outward),
            (Some(_), None) => self.orient_say(o, format!("{NAME}: pick a point on the surface")),
        }
    }

    pub(super) fn orient_input(&mut self, mut o: Orient, text: &str) -> Changed {
        if text.is_empty() {
            self.vpc = None;
            self.hud.cmd.message(format!("{NAME}: view unchanged"));
            self.sync();
            return Changed {
                redraw: true,
                ..Default::default()
            };
        }
        let mut point = None;
        for w in text.split_whitespace() {
            let (key, value) = w.split_once('=').unwrap_or((w, ""));
            let flag = match value.to_ascii_lowercase().as_str() {
                "" => None,
                "yes" | "y" | "true" => Some(true),
                "no" | "n" | "false" => Some(false),
                _ => return self.orient_say(o, format!("{NAME}: {key} must be Yes or No")),
            };
            let is = |full: &str| {
                full.to_ascii_lowercase()
                    .starts_with(&key.to_ascii_lowercase())
            };
            if key.len() >= 2 && is("Flip") {
                o.flip = flag.unwrap_or(!o.flip);
            } else if key.len() >= 2 && is("SetConstructionPlane") {
                o.set_cplane = flag.unwrap_or(!o.set_cplane);
            } else if key.len() >= 2 && is("InfinitePlane") {
                return self.orient_say(o, format!("{NAME}: InfinitePlane is not implemented yet"));
            } else if let Some(p) = super::curves1::typed_point(w) {
                point = Some(p);
            } else {
                return self.orient_say(o, format!("{NAME}: unknown option or point '{w}'"));
            }
        }
        let Some(p) = point else {
            return self.orient_ask(o);
        };
        let Some(id) = o.surface else {
            return self.orient_say(o, format!("{NAME}: select the surface first"));
        };
        if self.orient_solid(id).is_some() {
            return match self.orient_solid_at(id, p) {
                Some(h) => self.orient_to(o, h, true),
                None => self.orient_say(o, format!("{NAME}: no face of the solid near that point")),
            };
        }
        // The view ray through the typed point, either way along the view.
        let d = self.scene.camera().forward();
        let back = d.map(|c| -c);
        let hit = [d, back]
            .into_iter()
            .filter_map(|dir| self.orient_hit(o.surface, p, dir, -1e-9))
            .min_by(|a, b| a.1.t.total_cmp(&b.1.t));
        match hit {
            Some((_, h)) => self.orient_to(o, h, false),
            None => self.orient_say(
                o,
                format!("{NAME}: the view through that point misses the surface"),
            ),
        }
    }

    /// The active view looks at `hit` along its normal; the command ends.
    fn orient_to(&mut self, o: Orient, hit: Hit, outward: bool) -> Changed {
        let k = self.scene.active;
        let cam = &mut self.scene.views[k].camera;
        // OURS: a surface's stored orientation is not on the display face, so its normal
        // is taken on the side the view looks from (a solid's is outward); Flip: the other.
        let eye = cam.eye();
        let toward: f64 = (0..3)
            .map(|i| hit.normal[i] * (eye[i] - hit.point[i]))
            .sum();
        let n = if (!outward && toward < 0.0) != o.flip {
            hit.normal.map(|c| -c)
        } else {
            hit.normal
        };
        let up0 = cam.view_axes()[1];
        let Some((right, up)) = frame(n, up0) else {
            return self.orient_say(o, format!("{NAME}: the surface has no normal there"));
        };
        cam.rotation =
            narwhal_ui_core::view_gizmo::quat_from_columns(right, up, n).unwrap_or(cam.rotation);
        cam.target = hit.point;
        if o.set_cplane {
            cam.cplane = [hit.point, right, up, n];
        }
        self.vpc = None;
        let p = hit
            .point
            .map(|c| narwhal_command_core::text::format_num((c * 1e6).round() / 1e6));
        self.hud
            .cmd
            .message(format!("{NAME}: looking at {}", p.join(",")));
        self.sync();
        Changed {
            redraw: true,
            ..Default::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;

    use super::super::tests::last;

    fn said(a: &App, text: &str) -> bool {
        a.hud
            .cmd
            .transcript()
            .iter()
            .rev()
            .take(3)
            .any(|l| l.contains(text))
    }

    fn close(a: P3, b: P3) -> bool {
        (0..3).all(|i| (a[i] - b[i]).abs() < 1e-9)
    }

    /// A cylinder's side seen in Perspective: the view turns to look along the exact
    /// radial normal at the picked point; Flip looks from inside (a solid: the outward normal, whatever side the view was on); the CPlane follows only
    /// with SetConstructionPlane; UndoView takes the view back.
    #[cfg(feature = "exact")]
    #[test]
    fn orient_camera_to_a_cylinder_looks_along_the_exact_normal() {
        let mut a = app();
        // An exact solid cylinder of radius 2 about Z (its side an exact cylindrical face).
        typed(&mut a, "Cylinder\n0,0,0\n2\n4\n");
        assert!(a
            .scene
            .doc
            .objects
            .iter()
            .any(|o| matches!(o.geometry, Geometry::Solid(_))));
        let k = (0..a.scene.views.len())
            .find(|&i| a.scene.views[i].camera.label() == "Perspective")
            .expect("a Perspective view");
        a.scene.active = k;
        let before = a.scene.views[k].camera;
        // A point on the side facing the eye; its outward normal is (rx, ry, 0) exactly.
        let cam = a.scene.views[k].camera;
        let e = cam.eye();
        let l = e[0].hypot(e[1]);
        let (rx, ry) = (e[0] / l, e[1] / l);
        let p = [2.0 * rx, 2.0 * ry, 1.0];
        let (sx, sy) = crate::snap::project(&cam, p).unwrap();
        typed(&mut a, "OrientCameraToSrf\n");
        a.press_with(sx, sy, false, false);
        a.release(sx, sy);
        assert!(
            a.prompt().starts_with("Pick a point on the surface"),
            "{}",
            a.prompt()
        );
        typed(
            &mut a,
            &format!("SetConstructionPlane=Yes {},{},{}\n", p[0], p[1], p[2]),
        );
        let c = a.scene.views[k].camera;
        assert!(close(c.target, p), "{:?} {}", c.target, last(&a));
        // Toward the eye = the outward radial normal, exactly.
        assert!(
            close(c.view_axes()[2], [rx, ry, 0.0]),
            "{:?}",
            c.view_axes()
        );
        assert!(close(c.cplane[3], [rx, ry, 0.0]) && close(c.cplane[0], p));
        assert!((c.distance - before.distance).abs() < 1e-9);
        assert!(said(&a, "OrientCameraToSrf: looking at"), "{}", last(&a));
        typed(&mut a, "UndoView\n");
        assert!(close(a.scene.views[k].camera.target, before.target));
        // Flip looks from the other side; the CPlane stays without the option.
        let cplane = a.scene.views[k].camera.cplane;
        typed(&mut a, "OrientCameraToSrf\n");
        let cam = a.scene.views[k].camera;
        let (sx, sy) = crate::snap::project(&cam, p).unwrap();
        a.press_with(sx, sy, false, false);
        a.release(sx, sy);
        typed(&mut a, &format!("Flip {},{},{}\n", p[0], p[1], p[2]));
        let c = a.scene.views[k].camera;
        assert!(
            close(c.view_axes()[2], [-rx, -ry, 0.0]),
            "{:?}",
            c.view_axes()
        );
        assert_eq!(c.cplane, cplane);
        // No document change: nothing to Undo from it.
        assert!(a.vpc.is_none());
    }

    #[test]
    fn orient_camera_refuses_misses_and_unimplemented_options() {
        let mut a = app();
        typed(&mut a, "OrientCameraToSrf\n");
        typed(&mut a, "InfinitePlane\n");
        assert!(
            said(&a, "InfinitePlane is not implemented yet"),
            "{}",
            last(&a)
        );
        typed(&mut a, "1,2,3\n");
        assert!(said(&a, "select the surface first"), "{}", last(&a));
        let k = a.scene.active;
        let before = a.scene.views[k].camera;
        typed(&mut a, "\n");
        assert!(said(&a, "view unchanged"), "{}", last(&a));
        assert_eq!(a.scene.views[k].camera.target, before.target);
        assert!(a.vpc.is_none());
    }

    #[test]
    fn frame_keeps_up_and_falls_back_when_up_is_the_normal() {
        let (r, u) = frame([0.0, 0.0, 1.0], [0.0, 1.0, 0.0]).unwrap();
        assert!(close(r, [1.0, 0.0, 0.0]) && close(u, [0.0, 1.0, 0.0]));
        let (_, u) = frame([0.0, 0.0, 1.0], [0.0, 0.0, 1.0]).unwrap();
        assert!(close(u, [0.0, 1.0, 0.0]), "{u:?}");
        let (_, u) = frame([1.0, 0.0, 0.0], [1.0, 0.0, 0.0]).unwrap();
        assert!(close(u, [0.0, 0.0, 1.0]), "{u:?}");
    }

    /// A planar surface (not a solid): the camera looks down its exact normal from the
    /// side the view was on, and Flip from below.
    #[test]
    fn orient_camera_to_a_surface_takes_the_side_of_the_view() {
        let mut a = app();
        typed(&mut a, "Plane\n0,0,0\n4,4,0\n");
        assert!(a
            .scene
            .doc
            .objects
            .iter()
            .any(|o| matches!(o.geometry, Geometry::Brep { .. })));
        let k = (0..a.scene.views.len())
            .find(|&i| a.scene.views[i].camera.label() == "Perspective")
            .expect("a Perspective view");
        a.scene.active = k;
        assert!(a.scene.views[k].camera.eye()[2] > 0.0);
        let p = [1.0, 3.0, 0.0];
        for (flip, z) in [("", 1.0), ("Flip=Yes ", -1.0)] {
            let cam = a.scene.views[k].camera;
            let (sx, sy) = crate::snap::project(&cam, p).unwrap();
            typed(&mut a, "OrientCameraToSrf\n");
            a.press_with(sx, sy, false, false);
            a.release(sx, sy);
            typed(&mut a, &format!("{flip}1,3,0\n"));
            let c = a.scene.views[k].camera;
            assert!(close(c.target, p), "{:?} {}", c.target, last(&a));
            assert!(
                close(c.view_axes()[2], [0.0, 0.0, z]),
                "{flip}{:?}",
                c.view_axes()
            );
            typed(&mut a, "UndoView\n");
        }
    }
}
