// SPDX-License-Identifier: GPL-3.0-or-later
//! Cursor -> world point for point picks: object snaps (End, Point), Grid Snap on the
//! world XY construction plane, Ortho and a Tab direction lock relative to the
//! previous point.
//!
//! MEASURED (Rhino help user_interface/rhino_window): the Grid Snap pane toggles grid
//! snap; Ortho constrains to the construction-plane axes from the last point. OURS:
//! the 10 px object-snap radius, End/Point being the only object snaps implemented so
//! far, and object snaps winning over Grid Snap.

use crate::camera::Camera;
use crate::document::{Document, Geometry, NurbsCurve};
use crate::tess::{Shaded, P3};

/// OURS: object snap pick radius in pixels.
pub const OSNAP_RADIUS_PX: f64 = 10.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapKind {
    End,
    Point,
}

impl SnapKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::End => "End",
            Self::Point => "Point",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Modes {
    pub osnap: bool,
    pub grid: bool,
    pub ortho: bool,
    pub grid_spacing: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Snapped {
    pub point: P3,
    pub kind: Option<SnapKind>,
}

/// Projects a world point to viewport pixels; `None` behind the eye.
pub fn project(camera: &Camera, p: P3) -> Option<(f64, f64)> {
    let m = camera.view_projection();
    let v = [p[0], p[1], p[2], 1.0];
    let row = |r: usize| (0..4).map(|k| m[r * 4 + k] * v[k]).sum::<f64>();
    let w = row(3);
    (w > 1e-12).then(|| {
        (
            camera.x0 + (row(0) / w + 1.0) * camera.width / 2.0,
            camera.y0 + (1.0 - row(1) / w) * camera.height / 2.0,
        )
    })
}

fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// Where the cursor ray meets the view's construction plane.
pub fn plane_point(camera: &Camera, x: f64, y: f64) -> Option<P3> {
    let (o, d) = camera.ray(x, y);
    let [c, _, _, n] = camera.cplane;
    let dn = dot(d, n);
    if dn.abs() < 1e-12 {
        return None;
    }
    let t = dot([c[0] - o[0], c[1] - o[1], c[2] - o[2]], n) / dn;
    (t > 0.0).then(|| [0, 1, 2].map(|i| o[i] + d[i] * t))
}

fn curve_ends(c: &NurbsCurve) -> [P3; 2] {
    // Clamped NURBS (openNURBS' convention for every curve this host reads or makes):
    // the end points are the first and last control points.
    let p = |i: usize| {
        let h = &c.cvs[i * 4..i * 4 + 4];
        let w = if c.rational && h[3] != 0.0 { h[3] } else { 1.0 };
        [h[0] / w, h[1] / w, h[2] / w]
    };
    [p(0), p(c.cvs.len() / 4 - 1)]
}

/// OURS: a snap point counts as visible when no shaded face is nearer the eye along its
/// ray than this fraction of its distance (points ON a face stay visible).
pub const VISIBLE_TOLERANCE: f64 = 1e-4;

/// Depth test against the shaded display mesh (`None`: wireframe, everything visible).
pub fn visible(camera: &Camera, occluder: Option<&Shaded>, p: P3) -> bool {
    let Some(shaded) = occluder else {
        return true;
    };
    let (e, u) = camera.ray_to(p);
    let dist = (0..3).map(|i| (p[i] - e[i]).powi(2)).sum::<f64>().sqrt();
    if dist < 1e-12 {
        return true;
    }
    match crate::pick::first_hit(shaded, e, u) {
        Some((_, t)) => t >= dist * (1.0 - VISIBLE_TOLERANCE),
        None => true,
    }
}

/// Object snap candidates: point objects and curve / brep edge end points.
pub fn candidates(doc: &Document) -> Vec<(P3, SnapKind)> {
    let mut out = Vec::new();
    for o in doc.objects.iter().filter(|o| !doc.locked.contains(&o.id)) {
        match &o.geometry {
            Geometry::Point(p) => out.push((*p, SnapKind::Point)),
            Geometry::Curve(c) if c.cvs.len() >= 8 => {
                out.extend(curve_ends(c).map(|p| (p, SnapKind::End)))
            }
            Geometry::Brep { edges, .. } => {
                for e in edges.iter().filter(|e| e.cvs.len() >= 8) {
                    out.extend(curve_ends(e).map(|p| (p, SnapKind::End)));
                }
            }
            _ => {}
        }
    }
    out
}

/// The point a click at viewport pixel (x, y) picks. `from` is the previous point of
/// the running command (Ortho / direction lock reference); `lock` a unit direction.
pub fn snap(
    camera: &Camera,
    doc: &Document,
    occluder: Option<&Shaded>,
    x: f64,
    y: f64,
    modes: Modes,
    (from, lock): (Option<P3>, Option<P3>),
) -> Option<Snapped> {
    if modes.osnap {
        let best = candidates(doc)
            .into_iter()
            .filter(|(p, _)| visible(camera, occluder, *p))
            .filter_map(|(p, k)| {
                let (sx, sy) = project(camera, p)?;
                let d = ((sx - x).powi(2) + (sy - y).powi(2)).sqrt();
                (d <= OSNAP_RADIUS_PX).then_some((d, p, k))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0));
        if let Some((_, point, kind)) = best {
            return Some(Snapped {
                point,
                kind: Some(kind),
            });
        }
    }
    let mut p = plane_point(camera, x, y)?;
    let [c, ax, ay, _] = camera.cplane;
    // CPlane coordinates (u, v) of a world point, and back.
    let uv = |p: P3| {
        let r = [p[0] - c[0], p[1] - c[1], p[2] - c[2]];
        (dot(r, ax), dot(r, ay))
    };
    let at = |u: f64, v: f64| [0, 1, 2].map(|i| c[i] + ax[i] * u + ay[i] * v);
    if modes.grid && modes.grid_spacing > 0.0 {
        let s = modes.grid_spacing;
        let (u, v) = uv(p);
        p = at((u / s).round() * s, (v / s).round() * s);
    }
    if let Some(base) = from {
        if let Some(d) = lock {
            let t = (0..3).map(|i| (p[i] - base[i]) * d[i]).sum::<f64>();
            p = [0, 1, 2].map(|i| base[i] + d[i] * t);
        } else if modes.ortho {
            // Along the CPlane axis the cursor moved furthest on, through `base`.
            let r = [p[0] - base[0], p[1] - base[1], p[2] - base[2]];
            let axis = if dot(r, ax).abs() >= dot(r, ay).abs() {
                ax
            } else {
                ay
            };
            let t = dot(r, axis);
            p = [0, 1, 2].map(|i| base[i] + axis[i] * t);
        }
    }
    Some(Snapped {
        point: [p[0] + 0.0, p[1] + 0.0, p[2] + 0.0],
        kind: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::Object;

    fn camera() -> Camera {
        let mut c = Camera::new(640.0, 400.0);
        c.zoom_extents([-10.0, -10.0, 0.0], [10.0, 10.0, 5.0]);
        c
    }

    fn doc() -> Document {
        let line = NurbsCurve {
            order: 2,
            knots: vec![0.0, 1.0],
            cvs: vec![1.0, 1.0, 0.0, 1.0, 4.0, 1.0, 0.0, 1.0],
            rational: false,
        };
        Document {
            objects: vec![
                Object {
                    id: [1; 16],
                    color: [0; 4],
                    geometry: Geometry::Curve(line),
                },
                Object {
                    id: [2; 16],
                    color: [0; 4],
                    geometry: Geometry::Point([-3.0, 2.0, 0.0]),
                },
            ],
            ..Default::default()
        }
    }

    const ALL: Modes = Modes {
        osnap: true,
        grid: true,
        ortho: false,
        grid_spacing: 1.0,
    };

    #[test]
    fn object_snaps_win_within_the_radius() {
        let c = camera();
        let (x, y) = project(&c, [4.0, 1.0, 0.0]).unwrap();
        let s = snap(&c, &doc(), None, x + 6.0, y - 5.0, ALL, (None, None)).unwrap();
        assert_eq!((s.point, s.kind), ([4.0, 1.0, 0.0], Some(SnapKind::End)));
        let (x, y) = project(&c, [-3.0, 2.0, 0.0]).unwrap();
        let s = snap(&c, &doc(), None, x + 3.0, y, ALL, (None, None)).unwrap();
        assert_eq!(s.kind, Some(SnapKind::Point));
        // Osnap off: the grid point instead.
        let off = Modes {
            osnap: false,
            ..ALL
        };
        let s = snap(&c, &doc(), None, x + 3.0, y, off, (None, None)).unwrap();
        assert_eq!(s.kind, None);
    }

    #[test]
    fn grid_ortho_and_direction_lock() {
        let c = camera();
        let (x, y) = project(&c, [2.3, 5.6, 0.0]).unwrap();
        let grid = Modes {
            osnap: false,
            ..ALL
        };
        assert_eq!(
            snap(&c, &doc(), None, x, y, grid, (None, None))
                .unwrap()
                .point,
            [2.0, 6.0, 0.0]
        );
        let free = Modes::default();
        let p = snap(&c, &doc(), None, x, y, free, (None, None))
            .unwrap()
            .point;
        assert!((p[0] - 2.3).abs() < 1e-6 && (p[1] - 5.6).abs() < 1e-6);
        let ortho = Modes {
            ortho: true,
            ..free
        };
        let p = snap(&c, &doc(), None, x, y, ortho, (Some([2.0, 0.0, 0.0]), None))
            .unwrap()
            .point;
        assert!(p[0] == 2.0 && (p[1] - 5.6).abs() < 1e-6, "{p:?}");
        let s = 0.5f64.sqrt();
        let p = snap(
            &c,
            &doc(),
            None,
            x,
            y,
            free,
            (Some([0.0; 3]), Some([s, s, 0.0])),
        )
        .unwrap()
        .point;
        assert!(
            (p[0] - p[1]).abs() < 1e-9 && (p[0] - 3.95).abs() < 1e-6,
            "{p:?}"
        );
    }
}
