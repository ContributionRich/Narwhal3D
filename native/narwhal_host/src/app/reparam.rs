// SPDX-License-Identifier: GPL-3.0-or-later
//! Reparameterize (NEW in the native host; #1442): the picked curves and untrimmed
//! surfaces get a new parameter domain and keep their shape exactly. Only the knot
//! vectors change, by the affine map `t' = a + (t - t0) (b - a) / (t1 - t0)`; control
//! points and weights are untouched, so every point of the object stays where it was.
//!
//! The domain is typed as a start and an end (`end > start`); surfaces are asked for U,
//! then V. `Automatic` gives each curve the domain `0 .. its length`.
//!
//! OURS (intended, reported): the defaults shown are the first object's domain; every
//! picked object takes the typed domain; Automatic for surfaces, trimmed surfaces,
//! polysurfaces, solids and meshes are not implemented yet and say so by name, and a run
//! with any of them changes nothing. All objects of a run are ONE Undo record.
use super::super::quiet;
use super::{Kind, Step};
use crate::app::{App, Changed};
use crate::document::{Geometry, NurbsCurve, NurbsSurface};
use narwhal_host_document as hd;

/// The domain of an openNURBS knot vector of `count` control points and `order`.
fn domain_of(order: usize, count: usize, knots: &[f64]) -> Option<(f64, f64)> {
    (order >= 2 && count >= order && knots.len() == count + order - 2)
        .then(|| (knots[order - 2], knots[count - 1]))
}

/// The knots `knots` (domain `from`) mapped onto the domain `to`; the domain's own end
/// knots land exactly on `to`.
pub(super) fn remapped(knots: &[f64], from: (f64, f64), to: (f64, f64)) -> Vec<f64> {
    let (t0, t1) = from;
    let (a, b) = to;
    let k = (b - a) / (t1 - t0);
    knots
        .iter()
        .map(|&t| {
            if t == t0 {
                a
            } else if t == t1 {
                b
            } else {
                a + (t - t0) * k
            }
        })
        .collect()
}

/// A curve's domain, or a surface's U and V domains (a curve's repeated).
pub(super) fn domains(g: &Geometry) -> Option<[(f64, f64); 2]> {
    match g {
        Geometry::Curve(c) => {
            let d = domain_of(c.order, c.cvs.len() / 4, &c.knots)?;
            Some([d, d])
        }
        Geometry::Brep { faces, edges } if crate::authority::surface_object(faces, edges) => {
            let s = &faces[0].surface;
            Some([
                domain_of(s.order[0], s.count[0], &s.knots[0])?,
                domain_of(s.order[1], s.count[1], &s.knots[1])?,
            ])
        }
        _ => None,
    }
}

/// `g` on the new domains (`to[1]` only for surfaces). `Err`: why it cannot be.
pub(super) fn reparameterized(g: &Geometry, to: [(f64, f64); 2]) -> Result<Geometry, String> {
    let from = domains(g).ok_or_else(|| {
        let why = match g {
            Geometry::Brep { .. } => "trimmed surfaces and polysurfaces are not implemented yet",
            Geometry::Solid(_) => "solids and polysurfaces are not implemented yet",
            Geometry::Mesh { .. } => "meshes have no parameter domain",
            _ => "is not a curve or a surface",
        };
        why.to_string()
    })?;
    Ok(match g {
        Geometry::Curve(c) => Geometry::Curve(NurbsCurve {
            knots: remapped(&c.knots, from[0], to[0]),
            ..c.clone()
        }),
        Geometry::Brep { faces, .. } => {
            let mut f = faces[0].clone();
            let s = &f.surface;
            f.surface = NurbsSurface {
                knots: [
                    remapped(&s.knots[0], from[0], to[0]),
                    remapped(&s.knots[1], from[1], to[1]),
                ],
                ..s.clone()
            };
            Geometry::Brep {
                faces: vec![f],
                edges: Vec::new(),
            }
        }
        _ => unreachable!("domains() is Some only for curves and surfaces"),
    })
}

impl App {
    /// A typed domain start or end (Enter takes the default shown).
    pub(super) fn reparam_typed(&mut self, d: usize, text: &str) -> Changed {
        let s = self.xf();
        let default = match s.domain_start {
            None => s.current[d].0,
            Some(_) => s.current[d].1,
        };
        let v = if text.is_empty() {
            default
        } else {
            match text.parse::<f64>() {
                Ok(v) if v.is_finite() => v,
                _ => {
                    return self.curve_tool_say(
                        format!("Reparameterize: type a number, not \"{text}\""),
                        false,
                    )
                }
            }
        };
        let s = self.xf();
        let Some(start) = s.domain_start else {
            s.domain_start = Some(v);
            self.sync();
            return quiet();
        };
        if v <= start {
            s.domain_start = None;
            return self.curve_tool_say(
                "Reparameterize: the domain end must be greater than its start".into(),
                false,
            );
        }
        s.domain_start = None;
        s.domains.push((start, v));
        if d == 0 && s.surfaces {
            s.step = Step::Domain(1);
            self.sync();
            return quiet();
        }
        let to = match s.domains[..] {
            [u] => [u, u],
            [u, v, ..] => [u, v],
            [] => unreachable!("one domain was just pushed"),
        };
        self.reparam_apply(|_| Ok(to))
    }

    /// `Automatic`: each curve on `0 .. its length`.
    pub(super) fn reparam_automatic(&mut self) -> Changed {
        self.reparam_apply(|g| match g {
            // A straight curve's length is its chord, exactly.
            Geometry::Curve(c) if super::flow::straight(c) => {
                let p = |k: usize| {
                    let q = &c.cvs[4 * k..4 * k + 4];
                    [q[0] / q[3], q[1] / q[3], q[2] / q[3]]
                };
                let (a, b) = (p(0), p(c.cvs.len() / 4 - 1));
                let d = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
                Ok([(0.0, (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()); 2])
            }
            Geometry::Curve(c) => {
                let n = super::super::nurbs(c).ok_or("cannot be measured")?;
                let length = narwhal_pure_core::arclength::ArcLengthTable::new(&n)
                    .map(|t| t.total())
                    .filter(|l| *l > 0.0 && l.is_finite())
                    .ok_or("has no length")?;
                Ok([(0.0, length); 2])
            }
            Geometry::Brep { .. } => {
                Err("Automatic for surfaces is not implemented yet".to_string())
            }
            _ => Ok([(0.0, 1.0); 2]),
        })
    }

    /// Every chosen object on the domains `to` gives it, as ONE Undo record; any object
    /// that cannot be reparameterized refuses the whole run by name.
    fn reparam_apply(
        &mut self,
        to: impl Fn(&Geometry) -> Result<[(f64, f64); 2], String>,
    ) -> Changed {
        debug_assert_eq!(self.xf().kind, Kind::Reparameterize);
        let ids = self.xf().set.clone();
        let mut made: Vec<([u8; 16], Geometry)> = Vec::new();
        for id in &ids {
            let label = self.label_of(*id);
            let Some(g) = self.geometry_of(*id) else {
                continue;
            };
            let next = to(&g).and_then(|d| reparameterized(&g, d));
            match next {
                Ok(n) if n != g => made.push((id.0, n)),
                Ok(_) => {}
                Err(e) => {
                    return self.curve_tool_end(
                        format!("Reparameterize: '{label}' {e}; nothing changed"),
                        false,
                    )
                }
            }
        }
        if made.is_empty() {
            return self.curve_tool_end(
                "Reparameterize: the domains are already those; nothing changed".into(),
                false,
            );
        }
        let names: Vec<String> = made
            .iter()
            .filter_map(|(id, _)| self.display_name(hd::Id(*id)))
            .collect();
        let keep = self.selection_names();
        let res = self
            .history
            .modify_each(&mut self.scene.doc, &names, |id, g| {
                let (_, n) = made.iter().find(|(k, _)| k == id).ok_or("lost")?;
                *g = n.clone();
                Ok(())
            });
        self.scene.rebuild();
        self.select_names(&keep);
        match res {
            Ok(n) => self.curve_tool_end(format!("Reparameterized {n} object(s)"), true),
            Err(e) => self.curve_tool_end(format!("Reparameterize: {e}"), false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::super::tests::{app, typed};
    use super::*;
    use narwhal_pure_core::nearest::Nurbs;

    fn curve(a: &App, k: usize) -> NurbsCurve {
        match &a.scene.doc.objects[k].geometry {
            Geometry::Curve(c) => c.clone(),
            g => panic!("not a curve: {g:?}"),
        }
    }
    fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }
    fn log(a: &App) -> String {
        a.hud.cmd.transcript().join("\n")
    }
    fn said(a: &App, text: &str) -> bool {
        a.hud.cmd.transcript().iter().any(|l| l.contains(text))
            || a.prompts_seen.iter().any(|l| l.contains(text))
    }

    /// A curve on 0..1 put on 2..7: knots t' = 2 + 5t exactly; the point at t = 0.5 is
    /// the point at t' = 4.5; one Undo restores the knots.
    #[test]
    fn a_curve_domain_is_remapped_affinely_and_its_shape_kept() {
        let mut a = app();
        typed(&mut a, "Curve\n0,0,0\n0,6,0\n6,6,0\n6,0,0\n9,1,2\n\n");
        a.scene.selected.clear();
        typed(&mut a, "Reparameterize\n");
        let c0 = curve(&a, 0);
        // Put it on 0..1 first, then 0..1 -> 2..7.
        let id = a.scene.doc.objects[0].id_string();
        typed(&mut a, &format!("{id}\n0\n1\n"));
        let c1 = curve(&a, 0);
        assert_eq!(
            domains(&Geometry::Curve(c1.clone())),
            Some([(0.0, 1.0); 2]),
            "{}",
            log(&a)
        );
        assert_ne!(c1.knots, c0.knots, "the curve was not on 0..1 to start");
        let n = undos(&a);
        a.scene.selected.clear();
        typed(&mut a, &format!("Reparameterize\n{id}\n"));
        assert!(said(&a, "Domain start <0>"), "{}", log(&a));
        typed(&mut a, "2\n");
        assert!(said(&a, "Domain end <1>"), "{}", log(&a));
        typed(&mut a, "7\n");
        let c2 = curve(&a, 0);
        assert_eq!(undos(&a), n + 1);
        assert_eq!(
            (c2.order, &c2.cvs),
            (c1.order, &c1.cvs),
            "CVs and weights untouched"
        );
        for (t, t2) in c1.knots.iter().zip(&c2.knots) {
            assert_eq!(*t2, 2.0 + t * 5.0, "t' = 2 + 5t");
        }
        let p1 = Nurbs::new(c1.order, &c1.knots, &c1.cvs, c1.rational).unwrap();
        let p2 = Nurbs::new(c2.order, &c2.knots, &c2.cvs, c2.rational).unwrap();
        let (q1, q2) = (p1.point(0.5), p2.point(4.5));
        assert!(
            (0..3).all(|k| (q1[k] - q2[k]).abs() < 1e-12),
            "{q1:?} {q2:?}"
        );
        for i in 0..=20 {
            let t = f64::from(i) / 20.0;
            let (q1, q2) = (p1.point(t), p2.point(2.0 + 5.0 * t));
            assert!((0..3).all(|k| (q1[k] - q2[k]).abs() < 1e-12));
        }
        typed(&mut a, "Undo\n");
        assert_eq!(curve(&a, 0), c1);
        typed(&mut a, "Undo\n");
        assert_eq!(curve(&a, 0), c0);
        assert!(said(&a, "Reparameterized 1 object(s)"));
    }

    /// Automatic on a 5-unit line gives 0..5; an end not after the start is refused and
    /// asked again; a point in the set refuses the run by name with no Undo record.
    #[test]
    fn automatic_and_refusals() {
        let mut a = app();
        typed(&mut a, "Line\n1,1,0\n4,5,0\n");
        a.scene.selected = vec![0];
        typed(&mut a, "Reparameterize\n0\n1\n");
        a.scene.selected = vec![0];
        typed(&mut a, "Reparameterize\nAutomatic\n");
        assert!(said(&a, "Reparameterized 1 object(s)"), "{}", log(&a));
        let c = curve(&a, 0);
        assert_eq!(&c.knots[..], &[0.0, 5.0]);
        a.scene.selected = vec![0];
        typed(&mut a, "Reparameterize\n3\n3\n");
        assert!(said(&a, "must be greater than its start"), "{}", log(&a));
        assert!(a.crv_tool.is_some(), "still asking");
        typed(&mut a, "3\n2\n");
        assert!(said(&a, "must be greater than its start"));
        a.curve_tool_escape();
        typed(&mut a, "Point\n2,2,0\n");
        let n = undos(&a);
        a.scene.selected = vec![0, 1];
        typed(&mut a, "Reparameterize\n0\n9\n");
        assert!(
            said(&a, "is not a curve or a surface; nothing changed"),
            "{}",
            log(&a)
        );
        assert_eq!(curve(&a, 0), c);
        assert_eq!(undos(&a), n);
    }

    /// An untrimmed bilinear surface: U and V take their own domains, CVs untouched; a
    /// trimmed one is refused by name.
    #[test]
    fn a_surface_takes_u_and_v_domains() {
        let surface = NurbsSurface {
            order: [2, 2],
            count: [2, 2],
            knots: [vec![0.0, 1.0], vec![0.0, 4.0]],
            cvs: vec![
                0., 0., 0., 1., 0., 4., 0., 1., 3., 0., 1., 1., 3., 4., 0., 1.,
            ],
            rational: false,
        };
        let face = crate::document::Face {
            surface: surface.clone(),
            planar: false,
            outer_loop: Vec::new(),
            inner_loops: Vec::new(),
            uv_loops: Vec::new(),
        };
        let g = Geometry::Brep {
            faces: vec![face.clone()],
            edges: Vec::new(),
        };
        assert_eq!(domains(&g), Some([(0.0, 1.0), (0.0, 4.0)]));
        let Geometry::Brep { faces, .. } = reparameterized(&g, [(2.0, 3.0), (-1.0, 1.0)]).unwrap()
        else {
            panic!("a surface")
        };
        assert_eq!(faces[0].surface.knots, [vec![2.0, 3.0], vec![-1.0, 1.0]]);
        assert_eq!(faces[0].surface.cvs, surface.cvs);
        let mut trimmed = face;
        trimmed.uv_loops = vec![Vec::new()];
        let t = Geometry::Brep {
            faces: vec![trimmed],
            edges: Vec::new(),
        };
        assert!(reparameterized(&t, [(0.0, 1.0); 2])
            .unwrap_err()
            .contains("trimmed surfaces and polysurfaces are not implemented yet"));
    }

    #[test]
    fn remapping_hits_the_domain_ends_exactly() {
        let k = [0.1, 0.1, 0.1, 0.4, 0.7, 0.7, 0.7];
        let r = remapped(&k, (0.1, 0.7), (-3.0, 11.0));
        assert_eq!((r[0], r[6]), (-3.0, 11.0));
        assert!((r[3] - (-3.0 + 0.3 * 14.0 / 0.6)).abs() < 1e-12);
    }
}
