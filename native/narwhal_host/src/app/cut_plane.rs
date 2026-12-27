// SPDX-License-Identifier: GPL-3.0-or-later
//! CutPlane (#1482), run by the host itself (`shape_cmds` picks the objects and the
//! line points).
//!
//! MEASURED: objects are selected, then the start and end of a line; a planar surface
//! through the objects is made; the line prompts repeat until Enter. DERIVED: the plane
//! contains the line and is perpendicular to the active CPlane.
//!
//! OURS (flagged): the line direction is taken in the CPlane (its CPlane-normal part is
//! dropped); the rectangle covers the objects' bounding box (exact for solids) projected
//! onto the plane, padded on every side by 5% of its larger extent. Each cut is ONE
//! exact planar surface (a degree-1 untrimmed NURBS patch on four corners) and ONE Undo
//! record. `3Point` is not implemented yet; a line along the CPlane normal is refused.
use super::App;
use crate::document::{Face, Geometry, NurbsSurface};
use crate::tess::P3;
use narwhal_host_document as hd;

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn at(o: P3, u: P3, s: f64, n: P3, t: f64) -> P3 {
    [0, 1, 2].map(|k| o[k] + u[k] * s + n[k] * t)
}

/// The four corners (u-min v-min, u-min v-max, u-max v-min, u-max v-max) of the cutting
/// rectangle through `a`-`b`, perpendicular to the plane of normal `normal`, covering
/// the boxes `[xmin, ymin, zmin, xmax, ymax, zmax]`.
pub(super) fn cut_rectangle(
    a: P3,
    b: P3,
    normal: P3,
    boxes: &[[f64; 6]],
) -> Result<[P3; 4], String> {
    let nl = dot(normal, normal).sqrt();
    if nl.is_nan() || nl <= 0.0 || boxes.is_empty() {
        return Err("nothing to cut".into());
    }
    let n = normal.map(|v| v / nl);
    let d = sub(b, a);
    let along = dot(d, n);
    let u = [0, 1, 2].map(|k| d[k] - along * n[k]);
    let ul = dot(u, u).sqrt();
    let size = dot(d, d).sqrt();
    if ul.is_nan() || ul <= 1e-9 * size.max(1e-300) || size == 0.0 {
        return Err("the line must not run along the CPlane normal".into());
    }
    let u = u.map(|v| v / ul);
    let (mut lo, mut hi) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
    for bx in boxes {
        for c in 0..8 {
            let p = [
                bx[if c & 1 == 0 { 0 } else { 3 }],
                bx[if c & 2 == 0 { 1 } else { 4 }],
                bx[if c & 4 == 0 { 2 } else { 5 }],
            ];
            let q = sub(p, a);
            for (k, axis) in [u, n].into_iter().enumerate() {
                let s = dot(q, axis);
                lo[k] = lo[k].min(s);
                hi[k] = hi[k].max(s);
            }
        }
    }
    let pad = 0.05 * (hi[0] - lo[0]).max(hi[1] - lo[1]);
    if pad.is_nan() || pad <= 0.0 || !pad.is_finite() {
        return Err("the objects have no size".into());
    }
    let (s0, s1, t0, t1) = (lo[0] - pad, hi[0] + pad, lo[1] - pad, hi[1] + pad);
    Ok([
        at(a, u, s0, n, t0),
        at(a, u, s0, n, t1),
        at(a, u, s1, n, t0),
        at(a, u, s1, n, t1),
    ])
}

/// The exact planar surface on `corners` (see [`cut_rectangle`]).
pub(super) fn plane_surface(corners: [P3; 4]) -> Geometry {
    let cvs = corners
        .iter()
        .flat_map(|p| [p[0], p[1], p[2], 1.0])
        .collect();
    let side =
        |i: usize, j: usize| dot(sub(corners[j], corners[i]), sub(corners[j], corners[i])).sqrt();
    Geometry::Brep {
        faces: vec![Face {
            surface: NurbsSurface {
                order: [2, 2],
                count: [2, 2],
                knots: [vec![0.0, side(0, 2)], vec![0.0, side(0, 1)]],
                cvs,
                rational: false,
            },
            planar: true,
            outer_loop: Vec::new(),
            inner_loops: Vec::new(),
            uv_loops: Vec::new(),
        }],
        edges: Vec::new(),
    }
}

/// A box of `g` from its control points (curves and surfaces lie in their hulls).
fn hull_box(g: &Geometry) -> Option<[f64; 6]> {
    let pts: Vec<P3> = match g {
        Geometry::Point(p) => vec![*p],
        Geometry::Curve(c) => c
            .cvs
            .chunks(4)
            .map(|q| [q[0] / q[3], q[1] / q[3], q[2] / q[3]])
            .collect(),
        Geometry::Brep { faces, .. } => faces
            .iter()
            .flat_map(|f| {
                f.surface
                    .cvs
                    .chunks(4)
                    .map(|q| [q[0] / q[3], q[1] / q[3], q[2] / q[3]])
            })
            .collect(),
        _ => return None,
    };
    let mut b = [
        f64::INFINITY,
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    ];
    for p in pts {
        for k in 0..3 {
            b[k] = b[k].min(p[k]);
            b[k + 3] = b[k + 3].max(p[k]);
        }
    }
    b[0].is_finite().then_some(b)
}

impl App {
    /// The boxes of the picked objects: exact where the kernel holds the shape, else
    /// the control hull.
    pub(super) fn cut_plane_boxes(&self, names: &[String]) -> Vec<[f64; 6]> {
        let doc = self.history.authority.as_ref().map(|a| &a.doc);
        names
            .iter()
            .filter_map(|n| self.scene.doc.objects.iter().find(|o| &o.id_string() == n))
            .filter_map(|o| {
                let exact = match &o.geometry {
                    Geometry::Solid(_) => doc.and_then(|d| d.exact_bounds(hd::Id(o.id)).ok()),
                    _ => None,
                };
                exact.or_else(|| hull_box(&o.geometry))
            })
            .collect()
    }

    /// One cutting plane through `a`-`b`, as ONE Undo record; the message.
    pub(super) fn cut_plane_make(
        &mut self,
        names: &[String],
        a: P3,
        b: P3,
    ) -> Result<String, String> {
        let normal = self.scene.camera().cplane[3];
        let boxes = self.cut_plane_boxes(names);
        let c = cut_rectangle(a, b, normal, &boxes)?;
        let attrs = self.history.named("CutPlane", vec![None]);
        self.history.set_new_attrs(attrs, Vec::new());
        let r = self.history.add_all(
            &mut self.scene.doc,
            vec![plane_surface(c)],
            crate::edit::DEFAULT_COLOR,
        );
        self.scene.rebuild();
        r?;
        let w = dot(sub(c[2], c[0]), sub(c[2], c[0])).sqrt();
        let h = dot(sub(c[1], c[0]), sub(c[1], c[0])).sqrt();
        Ok(format!(
            "CutPlane: created a cutting plane {} x {}",
            super::measure::fmt_g(w, 6),
            super::measure::fmt_g(h, 6)
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;

    fn near(a: P3, b: P3) -> bool {
        dot(sub(a, b), sub(a, b)).sqrt() < 1e-9
    }

    /// A unit box cut along x = 0.5 in a Top CPlane: the plane x = 0.5, padded 5% of 1.
    #[test]
    fn the_rectangle_is_perpendicular_to_the_cplane_and_covers_the_box() {
        let c = cut_rectangle(
            [0.5, -3.0, 0.0],
            [0.5, 7.0, 2.0],
            [0.0, 0.0, 2.0],
            &[[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]],
        )
        .unwrap();
        assert!(near(c[0], [0.5, -0.05, -0.05]), "{c:?}");
        assert!(near(c[1], [0.5, -0.05, 1.05]), "{c:?}");
        assert!(near(c[2], [0.5, 1.05, -0.05]), "{c:?}");
        assert!(near(c[3], [0.5, 1.05, 1.05]), "{c:?}");
        assert!(
            cut_rectangle([0.0; 3], [0.0, 0.0, 5.0], [0.0, 0.0, 1.0], &[[0.0; 6]])
                .unwrap_err()
                .contains("CPlane normal")
        );
    }

    fn surface(a: &App, k: usize) -> NurbsSurface {
        match &a.scene.doc.objects[k].geometry {
            Geometry::Brep { faces, .. } => faces[0].surface.clone(),
            g => panic!("not a surface: {g:?}"),
        }
    }
    fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    /// Two cuts through a line, each ONE Undo record; the planes are exact planar
    /// patches through the picked lines; 3Point says not implemented yet.
    #[test]
    fn cutplane_makes_one_plane_per_line_until_enter() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n10,0,4\n");
        a.scene.selected = vec![0];
        typed(&mut a, "CutPlane\n");
        typed(&mut a, "3Point\n");
        assert!(a
            .hud
            .cmd
            .transcript()
            .iter()
            .any(|l| l == "CutPlane: 3Point is not implemented yet"));
        let before = undos(&a);
        typed(&mut a, "5,-1,0\n5,1,0\n");
        assert_eq!(undos(&a), before + 1);
        let t = a.hud.cmd.transcript();
        assert!(
            t.iter()
                .any(|l| l.starts_with("CutPlane: created a cutting plane")),
            "{t:?}"
        );
        let s = surface(&a, 1);
        for q in s.cvs.chunks(4) {
            assert!((q[0] - 5.0).abs() < 1e-12, "x = 5: {q:?}");
        }
        typed(&mut a, "2,-1,0\n2,1,0\n\n");
        assert_eq!(a.scene.doc.objects.len(), 3);
        assert_eq!(undos(&a), before + 2);
        assert!(a.shapec.is_none(), "Enter ends");
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 2);
    }
}
