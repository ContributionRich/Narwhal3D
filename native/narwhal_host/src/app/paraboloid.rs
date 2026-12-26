// SPDX-License-Identifier: GPL-3.0-or-later
//! Paraboloid (#1296): an exact paraboloid, the surface of revolution of a parabola.
//!
//! MEASURED (help): Focus mode (the default) picks the focus, the opening direction and
//! the end; Vertex mode picks the vertex, the focus and the end. Options MarkFocus (a
//! point object at the focus) and Solid (the open rim capped with a planar disc).
//!
//! The parabola is exact: `r^2 = 4 f t` from the vertex is the degree-2 NON-rational
//! Bezier `V, V + R/2 w, V + H u + R w` (rim radius `R`, height `H` along the axis `u`),
//! revolved a full turn about the axis by the exact `revolve` recipe, and for Solid
//! closed by the exact `cap` recipe (2 faces, airtight). Never facets.
//!
//! OURS (flagged): Focus mode's end point lies ON the paraboloid (it fixes the focal
//! length `f = (|E - F| - h) / 2`, `h` its height above the focus); Vertex mode's end
//! fixes only the height (its projection on the axis) and the rim radius is
//! `2 sqrt(f H)`. An end on the axis (Focus mode), at or behind the vertex, or a focus on
//! the vertex is refused and asked again. Options are not sticky between runs; MarkFocus
//! and Solid default to No.
use super::boolean_bg::{Build, Built, HostCmd};
use super::{App, Changed};
use crate::document::Geometry;
use crate::tess::P3;
use serde_json::json;

/// The options on the command line.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Options {
    pub vertex: bool,
    pub mark_focus: bool,
    pub solid: bool,
}

/// One paraboloid: vertex, unit axis, focal length, height, rim radius and the unit
/// radial direction of the profile.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Shape {
    pub vertex: P3,
    pub axis: P3,
    pub focal: f64,
    pub height: f64,
    pub radius: f64,
    pub radial: P3,
}

const EPS: f64 = 1e-9;

/// Two picks too close to tell apart.
pub(super) fn coincident(a: P3, b: P3) -> bool {
    len(sub(a, b)) <= EPS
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
fn along(p: P3, d: P3, s: f64) -> P3 {
    [p[0] + d[0] * s, p[1] + d[1] * s, p[2] + d[2] * s]
}

/// Any unit vector perpendicular to the unit `u`.
fn perpendicular(u: P3) -> P3 {
    let t = if u[0].abs() < 0.9 {
        [1.0, 0.0, 0.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let w = sub(t, [u[0] * dot(t, u), u[1] * dot(t, u), u[2] * dot(t, u)]);
    let l = len(w);
    w.map(|v| v / l)
}

impl Shape {
    /// Focus mode: focus `f`, a point `d` along the opening direction, end `e`.
    pub fn from_focus(focus: P3, direction: P3, end: P3) -> Result<Shape, String> {
        let dl = len(sub(direction, focus));
        if dl <= EPS {
            return Err("the direction point must differ from the focus".into());
        }
        let u = sub(direction, focus).map(|v| v / dl);
        let d = sub(end, focus);
        let h = dot(d, u);
        let radial = sub(d, u.map(|v| v * h));
        let rho = len(radial);
        if rho <= EPS {
            return Err("the end point is on the axis".into());
        }
        let focal = (len(d) - h) / 2.0;
        Ok(Shape {
            vertex: along(focus, u, -focal),
            axis: u,
            focal,
            height: h + focal,
            radius: rho,
            radial: radial.map(|v| v / rho),
        })
    }

    /// Vertex mode: vertex `v`, focus `f`, end `e` (only its height counts).
    pub fn from_vertex(vertex: P3, focus: P3, end: P3) -> Result<Shape, String> {
        let focal = len(sub(focus, vertex));
        if focal <= EPS {
            return Err("the focus must differ from the vertex".into());
        }
        let u = sub(focus, vertex).map(|v| v / focal);
        let d = sub(end, vertex);
        let height = dot(d, u);
        if height <= EPS {
            return Err("the end must be beyond the vertex".into());
        }
        let r = sub(d, u.map(|v| v * height));
        let radial = if len(r) > EPS {
            r.map(|v| v / len(r))
        } else {
            perpendicular(u)
        };
        Ok(Shape {
            vertex,
            axis: u,
            focal,
            height,
            radius: 2.0 * (focal * height).sqrt(),
            radial,
        })
    }

    pub fn focus(&self) -> P3 {
        along(self.vertex, self.axis, self.focal)
    }

    /// The exact recipe: the parabola's revolution, capped for a solid.
    pub fn recipe(&self, solid: bool) -> serde_json::Value {
        let v = self.vertex;
        let mid = along(v, self.radial, self.radius / 2.0);
        let rim = along(along(v, self.axis, self.height), self.radial, self.radius);
        let revolve = json!({"kind": "revolve",
            "profile": {"ctype": "nurbs", "degree": 2, "poles": [v, mid, rim],
                "weights": [1.0, 1.0, 1.0], "knots": [0.0, 0.0, 1.0, 1.0]},
            "origin": v, "axis": self.axis, "angle": 360.0});
        if solid {
            json!({"kind": "cap", "a": revolve,
                "tolerance": crate::commands::DOCUMENT_TOLERANCE})
        } else {
            revolve
        }
    }
}

/// The exact build (heavy OCCT work: runs on a worker in a live session).
pub(super) fn build(shape: Shape, o: Options) -> Build {
    Box::new(move || {
        let mut made = vec![super::exact_solid("Paraboloid", shape.recipe(o.solid))?];
        if o.mark_focus {
            made.push(Geometry::Point(shape.focus()));
        }
        Ok(Built {
            made,
            remove: Vec::new(),
            color: crate::edit::DEFAULT_COLOR,
            extra: None,
            suffix: None,
        })
    })
}

impl App {
    /// Paraboloid's prompt for the next point, with its options.
    pub(super) fn parab_ask_text(n: usize, o: Options) -> String {
        let yn = |b: bool| if b { "Yes" } else { "No" };
        match (o.vertex, n) {
            (false, 0) => format!(
                "Focus of paraboloid ( Vertex  MarkFocus={}  Solid={} ):",
                yn(o.mark_focus),
                yn(o.solid)
            ),
            (true, 0) => format!(
                "Vertex of paraboloid ( Focus  MarkFocus={}  Solid={} ):",
                yn(o.mark_focus),
                yn(o.solid)
            ),
            (false, 1) => "Paraboloid direction:".into(),
            (true, 1) => "Focus of paraboloid:".into(),
            _ => "End of paraboloid:".into(),
        }
    }

    /// The paraboloid of three picked points, built now or on a worker, ONE Undo step.
    pub(super) fn parab_make(&mut self, pts: [P3; 3], o: Options) -> Result<Changed, String> {
        let shape = if o.vertex {
            Shape::from_vertex(pts[0], pts[1], pts[2])
        } else {
            Shape::from_focus(pts[0], pts[1], pts[2])
        }?;
        let b = build(shape, o);
        if self.host_job_allowed() {
            if self.spawn_host_effect(b, HostCmd::Paraboloid) {
                self.hud
                    .cmd
                    .message("Paraboloid: computing the exact surface... (Esc cancels)");
                return Ok(Changed {
                    redraw: true,
                    ..Default::default()
                });
            }
            return Err("no worker thread could start".into());
        }
        Ok(self.parab_publish(b(), Vec::new(), None))
    }

    /// Commits a built paraboloid (from the worker or inline) as ONE Undo step.
    pub(super) fn parab_publish(
        &mut self,
        built: Result<Built, String>,
        prepared: Vec<(crate::exact::Source, narwhal_host_document::PreparedObject)>,
        display: Option<crate::exact::Prepared>,
    ) -> Changed {
        let r = built.and_then(|b| self.publish_built(b, prepared, display));
        self.scene.rebuild();
        self.scene.selected.clear();
        self.hud.cmd.message(match r {
            Ok((names, _)) => format!("Created {names}"),
            Err(e) => format!("Paraboloid: {e}"),
        });
        self.sync();
        Changed {
            redraw: true,
            geometry: true,
            upload: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// f = 1, height 4 from the vertex: rim radius 2 sqrt(4) = 4 (Vertex mode); Focus
    /// mode through the same rim point gives the same paraboloid.
    #[test]
    fn shapes_from_vertex_and_focus_agree() {
        let v = Shape::from_vertex([0.0; 3], [0.0, 0.0, 1.0], [3.0, 0.0, 4.0]).unwrap();
        assert_eq!((v.focal, v.height), (1.0, 4.0));
        assert!((v.radius - 4.0).abs() < 1e-12, "{}", v.radius);
        let f = Shape::from_focus([0.0, 0.0, 1.0], [0.0, 0.0, 5.0], [4.0, 0.0, 4.0]).unwrap();
        assert!((f.focal - 1.0).abs() < 1e-12, "{}", f.focal);
        assert!((f.height - 4.0).abs() < 1e-12 && (f.radius - 4.0).abs() < 1e-12);
        assert!(len(f.vertex) < 1e-12, "{:?}", f.vertex);
        // The parabola passes through the end point: r^2 = 4 f t.
        assert!((f.radius * f.radius - 4.0 * f.focal * f.height).abs() < 1e-12);
        assert!(Shape::from_focus([0.0; 3], [0.0, 0.0, 1.0], [0.0, 0.0, 3.0]).is_err());
        assert!(Shape::from_vertex([0.0; 3], [0.0; 3], [1.0, 0.0, 1.0]).is_err());
        assert!(Shape::from_vertex([0.0; 3], [0.0, 0.0, 1.0], [1.0, 0.0, -1.0]).is_err());
    }

    #[cfg(feature = "exact")]
    fn inspect(a: &App) -> crate::exact::Inspection {
        let s = a
            .scene
            .doc
            .objects
            .iter()
            .find_map(|o| match &o.geometry {
                Geometry::Solid(s) => Some(s.clone()),
                _ => None,
            })
            .expect("a paraboloid");
        crate::exact::inspect_brep(&crate::exact::brep_bytes(&s).unwrap()).unwrap()
    }

    /// Vertex mode f = 1, height 4, Solid: rim radius 4, 2 faces (the revolved parabola
    /// and its planar disc), airtight, volume pi r^2 h / 2 = 32 pi exactly; ONE Undo
    /// step with the focus marked. Focus mode makes one open surface. A focus on the
    /// vertex is asked for again.
    #[cfg(feature = "exact")]
    #[test]
    fn a_solid_paraboloid_is_exact_and_one_undo() {
        use super::super::tests::{app, typed};
        let mut a = app();
        let undos = |a: &App| a.history.authority.as_ref().unwrap().doc.undo_count();
        let n = undos(&a);
        typed(
            &mut a,
            "Paraboloid\nVertex\nSolid=Yes\nMarkFocus=Yes\n0,0,0\n0,0,0\n",
        );
        assert!(a.annotating.is_some(), "{:?}", a.hud.cmd.transcript());
        typed(&mut a, "0,0,1\n3,0,4\n");
        assert_eq!(undos(&a), n + 1, "{:?}", a.hud.cmd.transcript());
        assert!(a.annotating.is_none());
        let i = inspect(&a);
        assert_eq!((i.face_count, i.airtight), (2, 1), "{i:?}");
        assert_eq!(i.kinds[0], 1, "one planar disc {:?}", i.kinds);
        let v = 32.0 * std::f64::consts::PI;
        assert!((i.volume - v).abs() < 1e-6 * v, "{} vs {v}", i.volume);
        let (lo, hi) = crate::exact::tight_bounds(match &a.scene.doc.objects[0].geometry {
            Geometry::Solid(s) => s,
            _ => panic!("the solid comes first"),
        })
        .unwrap();
        assert!(
            (hi[0] - 4.0).abs() < 1e-6 && (lo[0] + 4.0).abs() < 1e-6,
            "{lo:?} {hi:?}"
        );
        assert!(a
            .scene
            .doc
            .objects
            .iter()
            .any(|o| o.geometry == Geometry::Point([0.0, 0.0, 1.0])));
        let mut b = app();
        typed(&mut b, "Paraboloid\n0,0,1\n0,0,5\n4,0,4\n");
        let i = inspect(&b);
        assert_eq!((i.face_count, i.airtight), (1, 0), "{i:?}");
        assert_eq!(b.scene.doc.objects.len(), 1);
    }
}
