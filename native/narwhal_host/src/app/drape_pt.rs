//! SPDX-License-Identifier: GPL-3.0-or-later
//! DrapePt (#1771): a grid of points laid over the visible objects inside a rectangle drawn
//! in the active viewport.
//!
//! One ray for each place of the grid looks along the view direction; where it first meets
//! a surface, polysurface, solid or mesh a point object is added, exactly there
//! (`narwhal_pure_core::drape`: the NURBS faces with their trims, never their display
//! triangles; a mesh on its own triangles). A ray that meets nothing adds no point.
//!
//! OURS: `Spacing` (1 at the start, in model units) counts from the first corner toward the
//! second, along the view's right and up directions, so both sides are on the grid when it
//! divides them; a ray within the model tolerance of a border meets it; curves, points, hatches and
//! annotations let the rays pass; at most [`MOST`] rays; the wording. A perspective view is
//! not implemented yet, nor is a solid without an exact NURBS form or inside a block.
use super::*;
use crate::document::Face;
use narwhal_pure_core::coords_message::py_format_g;
use narwhal_pure_core::drape::{first_points, Face as RayFace, Frame, Grid, Trim};
use narwhal_pure_core::project_ops::NurbsSurfaceData;

const NAME: &str = "DrapePt";
/// More rays than this ask for a wider spacing.
const MOST: usize = 10_000;

#[derive(Clone, Debug)]
pub(super) struct Session {
    first: Option<P3>,
    spacing: f64,
}

impl Default for Session {
    fn default() -> Self {
        Session {
            first: None,
            spacing: 1.0,
        }
    }
}

impl Session {
    pub(super) fn options(&self) -> Vec<String> {
        vec![format!("Spacing={}", py_format_g(self.spacing))]
    }

    pub(super) fn prompt(&self) -> &'static str {
        match self.first {
            None => "First corner of point grid:",
            Some(_) => "Opposite corner:",
        }
    }

    /// The rectangle from the first corner to the cursor, square to the view.
    pub(super) fn wires(&self, cam: &crate::camera::Camera, cursor: Option<P3>) -> Vec<Vec<P3>> {
        let (Some(a), Some(b)) = (self.first, cursor) else {
            return Vec::new();
        };
        vec![rectangle(cam, a, b)]
    }
}

/// The rectangle between two corners, square to the view, at the depth of the first.
pub(super) fn rectangle(cam: &crate::camera::Camera, a: P3, b: P3) -> Vec<P3> {
    let f = frame(cam);
    let ([x0, y0, z], [x1, y1, _]) = (f.local(a), f.local(b));
    let ring = [[x0, y0], [x1, y0], [x1, y1], [x0, y1], [x0, y0]];
    ring.map(|[x, y]| f.world([x, y, z])).to_vec()
}

/// The view's right, up and forward directions.
pub(super) fn frame(cam: &crate::camera::Camera) -> Frame {
    let [right, up, _] = cam.view_axes();
    Frame([right, up, cam.forward()])
}

/// The faces and meshes the rays can meet.
#[derive(Default)]
struct Shapes {
    /// Each surface with its points as pure_core takes them, `[x, y, z, w]`.
    faces: Vec<(Face, Vec<f64>)>,
    meshes: Vec<(Vec<P3>, Vec<[u32; 3]>)>,
}

impl Shapes {
    fn add(&mut self, g: Geometry) {
        match g {
            Geometry::Mesh {
                vertices,
                triangles,
            } => self.meshes.push((vertices, triangles)),
            Geometry::Brep { faces, .. } => self.faces.extend(faces.into_iter().map(|f| {
                let plain = (f.surface.cvs.chunks_exact(4))
                    .flat_map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3], h[3]])
                    .collect();
                (f, plain)
            })),
            _ => {}
        }
    }
}

impl App {
    fn drape_pt_session(&mut self) -> &mut Session {
        &mut self.crv_tool.as_mut().expect("running").drape_pt
    }

    /// A typed answer that is no option: a corner, a spacing, or Enter.
    pub(super) fn drape_pt_input(&mut self, text: &str) -> Changed {
        if text.is_empty() {
            return self.curve_tool_cancel();
        }
        if text.parse::<f64>().is_ok() {
            return self.drape_pt_option("Spacing", Some(text.into()));
        }
        match typed_point(text) {
            Some(q) => self.drape_pt_point(q),
            None => self.curve_tool_say(format!("Unknown answer \"{text}\""), false),
        }
    }

    pub(super) fn drape_pt_option(&mut self, opt: &str, value: Option<String>) -> Changed {
        let spacing = value
            .and_then(|v| v.parse().ok())
            .filter(|v: &f64| v.is_finite() && *v > 0.0);
        let Some(spacing) = spacing else {
            let say = format!("{opt} needs a number above 0, as {opt}=2");
            return self.curve_tool_say(say, false);
        };
        self.drape_pt_session().spacing = spacing;
        self.ask_curve_tool();
        quiet()
    }

    pub(super) fn drape_pt_point(&mut self, q: P3) -> Changed {
        let s = self.drape_pt_session();
        let Some(first) = s.first else {
            s.first = Some(q);
            self.ask_curve_tool();
            return quiet();
        };
        let spacing = s.spacing;
        // A rectangle that cannot be used asks for its second corner again.
        let cam = self.scene.views[self.scene.active].camera;
        if !cam.parallel {
            return self.curve_tool_say(
                format!("{NAME} in a perspective view is not implemented yet; use a parallel view"),
                false,
            );
        }
        let f = frame(&cam);
        let [a, b] = [first, q].map(|p| f.local(p)).map(|p| [p[0], p[1]]);
        let Some(grid) = Grid::over(a, b, spacing) else {
            return self.curve_tool_say(
                format!("{NAME}: the rectangle has no area; nothing added"),
                false,
            );
        };
        if grid.total() > MOST {
            return self.curve_tool_say(
                format!("{NAME}: more than {MOST} points; use a wider Spacing"),
                false,
            );
        }
        match self.drape_pt_run(f, &grid, [a, b]) {
            Ok((0, _)) => self.curve_tool_end(
                format!("{NAME}: no object under the grid; nothing added"),
                false,
            ),
            Ok((n, missed)) => {
                let s = if n == 1 { "" } else { "s" };
                let mut msg = format!("{NAME}: {n} point{s} added");
                if missed > 0 {
                    msg += &format!("; {missed} of the grid's places are over no object");
                }
                self.curve_tool_end(msg, true)
            }
            Err(e) => self.curve_tool_end(format!("{NAME}: {e}; nothing added"), false),
        }
    }

    /// Adds the points as ONE Undo step: how many, and how many rays met nothing.
    fn drape_pt_run(
        &mut self,
        frame: Frame,
        grid: &Grid,
        corners: [[f64; 2]; 2],
    ) -> Result<(usize, usize), String> {
        let found = self.drape_rays(corners, true, &[(frame, *grid)])?.remove(0);
        let points: Vec<Geometry> = found.into_iter().flatten().map(Geometry::Point).collect();
        let n = points.len();
        if n > 0 {
            let color = crate::edit::DEFAULT_COLOR;
            let done = self.history.add_all(&mut self.scene.doc, points, color);
            self.scene.rebuild();
            done?;
        }
        Ok((n, grid.total() - n))
    }

    /// What the rays of each frame and grid first meet of the visible objects under the
    /// rectangle, the locked ones only with `locked`. The frames share right and up.
    pub(super) fn drape_rays(
        &mut self,
        corners: [[f64; 2]; 2],
        locked: bool,
        rays: &[(Frame, Grid)],
    ) -> Result<Vec<Vec<Option<P3>>>, String> {
        let Some(&(frame, _)) = rays.first() else {
            return Ok(Vec::new());
        };
        let shapes = self.drape_shapes(frame, corners, locked)?;
        let tol = self.model_tolerance();
        let bad = "a surface cannot be evaluated";
        let mut surfaces = Vec::with_capacity(shapes.faces.len());
        for (f, cvs) in &shapes.faces {
            let s = &f.surface;
            let ([p, q], [n, m], [u, v]) = (s.order, s.count, &s.knots);
            surfaces.push(NurbsSurfaceData::new(p - 1, q - 1, n, m, u, v, cvs).ok_or(bad)?);
        }
        let meshes: Vec<(&[P3], &[[u32; 3]])> = (shapes.meshes.iter())
            .map(|(v, t)| (&v[..], &t[..]))
            .collect();
        let mut found = Vec::with_capacity(rays.len());
        for (frame, grid) in rays {
            let mut faces = Vec::with_capacity(surfaces.len());
            for ((f, _), s) in shapes.faces.iter().zip(&surfaces) {
                let loops: Vec<Vec<Trim>> = (f.uv_loops.iter())
                    .map(|l| {
                        l.iter()
                            .map(|c| (c.order, &c.knots[..], &c.cvs[..]))
                            .collect()
                    })
                    .collect();
                faces.push(RayFace::new(*frame, s, &loops, tol).ok_or(bad)?);
            }
            found.push(first_points(*frame, grid, &faces, &meshes, tol));
        }
        Ok(found)
    }

    /// What is drawn under the rectangle and has a surface.
    fn drape_shapes(
        &mut self,
        frame: Frame,
        corners: [[f64; 2]; 2],
        locked: bool,
    ) -> Result<Shapes, String> {
        self.ensure_authority()?;
        let doc = &self.history.authority.as_ref().ok_or("no document")?.doc;
        let mut shapes = Shapes::default();
        for o in &self.scene.doc.objects {
            if !locked && self.scene.doc.locked.contains(&o.id) {
                continue;
            }
            let id = hd::Id(o.id);
            let refuse = |what: &str| -> Result<(), String> {
                match self.drape_reaches(id, &o.geometry, frame, corners) {
                    true => Err(format!(
                        "'{}' {what}, which is not implemented yet",
                        self.label_of(id)
                    )),
                    false => Ok(()),
                }
            };
            match &o.geometry {
                Geometry::Mesh { .. } => shapes.add(o.geometry.clone()),
                Geometry::Brep { .. } | Geometry::Solid(_) => {
                    // The document's NURBS faces; a hatch is drawn as faces but is none.
                    let form = (doc.object(id))
                        .and_then(|o| o.geometry.user_string(hd::DOCUMENT_FORM_KEY));
                    let shown = doc
                        .display(id)
                        .map_err(|e| e.message().trim().to_string())?;
                    match shown {
                        hd::display::DisplayGeometry::Hatch { .. } => {}
                        d => match crate::authority::from_display(d) {
                            Some(g @ Geometry::Brep { .. }) if form != Some("triangulated") => {
                                shapes.add(g)
                            }
                            _ => refuse("is a solid without an exact NURBS form")?,
                        },
                    }
                }
                Geometry::Instance(parts) => {
                    for (g, _) in parts {
                        match g {
                            Geometry::Solid(_) => refuse("is a block with a solid in it")?,
                            g => shapes.add(g.clone()),
                        }
                    }
                }
                Geometry::Curve(_)
                | Geometry::Point(_)
                | Geometry::Points(_)
                | Geometry::Annotation { .. } => {}
            }
        }
        Ok(shapes)
    }

    /// Whether the object may lie under the rectangle, by its box.
    fn drape_reaches(&self, id: hd::Id, g: &Geometry, frame: Frame, [a, b]: [[f64; 2]; 2]) -> bool {
        let boxes: Vec<(P3, P3)> = match g {
            Geometry::Instance(parts) => (parts.iter())
                .filter(|(g, _)| matches!(g, Geometry::Solid(_)))
                .filter_map(|(g, _)| self.mesh_extent(id, g).ok())
                .collect(),
            g => self.mesh_extent(id, g).ok().into_iter().collect(),
        };
        // An object that cannot be measured may be anywhere.
        boxes.is_empty()
            || boxes.iter().any(|(lo, hi)| {
                let corner =
                    |k: usize| std::array::from_fn(|i| if k >> i & 1 == 1 { hi[i] } else { lo[i] });
                let at: Vec<P3> = (0..8).map(|k| frame.local(corner(k))).collect();
                (0..2).all(|k| {
                    let least = at.iter().map(|p| p[k]).fold(f64::INFINITY, f64::min);
                    let most = at.iter().map(|p| p[k]).fold(f64::NEG_INFINITY, f64::max);
                    least <= a[k].max(b[k]) && most >= a[k].min(b[k])
                })
            })
    }
}

#[cfg(test)]
#[path = "drape_pt_tests.rs"]
mod tests;
