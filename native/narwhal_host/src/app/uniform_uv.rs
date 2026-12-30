// SPDX-License-Identifier: GPL-3.0-or-later
//! MakeUniformUV (NEW in the native host; #1630): the picked untrimmed surfaces get a
//! uniform knot vector in U, V or both. Control points, weights, degrees and domains are
//! kept, so the shape may change slightly (exactly like MakeUniform on curves); the other
//! direction's knots are untouched. `narwhal_pure_core::make_uniform::make_uniform_surface`
//! computes the knots; nothing is fitted or sampled.
//!
//! OURS (intended, reported): the direction is asked once after the selection; Enter takes
//! Both. Trimmed surfaces, polysurfaces, solids, curves and meshes refuse the whole run by
//! name and nothing changes. A surface whose rows are neither all clamped nor all periodic
//! is refused as not implemented yet. All changed surfaces are ONE Undo record.
use super::Kind;
use crate::app::{App, Changed};
use crate::document::{Geometry, NurbsSurface};
use narwhal_host_document as hd;
use narwhal_pure_core::make_uniform::{make_uniform_surface, Uniform};

pub(super) const NAME: &str = "MakeUniformUV";
/// OURS prompts.
pub(super) const SELECT: &str = "Select surfaces to make uniform:";
pub(super) const DIRECTION: &str = "Direction to make uniform <Both>:";
pub(super) const OPTIONS: [&str; 3] = ["U", "V", "Both"];

/// The directions an option names.
fn directions(opt: &str) -> &'static [usize] {
    match opt {
        "U" => &[0],
        "V" => &[1],
        _ => &[0, 1],
    }
}

/// `g` with uniform knots in `dirs`; `Ok(None)` when it is uniform there already.
pub(super) fn made_uniform(g: &Geometry, dirs: &[usize]) -> Result<Option<Geometry>, String> {
    let Geometry::Brep { faces, edges } = g else {
        return Err(match g {
            Geometry::Curve(_) => "is a curve -- use MakeUniform",
            Geometry::Mesh { .. } => "is a mesh and has no knots",
            _ => "is not a surface (solids and polysurfaces are not implemented yet)",
        }
        .to_string());
    };
    if !crate::authority::surface_object(faces, edges) {
        return Err("trimmed surfaces and polysurfaces are not implemented yet".into());
    }
    let s: &NurbsSurface = &faces[0].surface;
    let mut knots = s.knots.clone();
    let mut changed = false;
    for &d in dirs {
        match make_uniform_surface(s.order, s.count, &s.knots, &s.cvs, s.rational, d)
            .map_err(|_| "has invalid surface data".to_string())?
        {
            Uniform::Knots(k) => {
                knots[d] = k;
                changed = true;
            }
            Uniform::Unchanged => {}
            Uniform::Unsupported => {
                let dir = ["U", "V"][d];
                return Err(format!(
                    "is neither clamped nor periodic in {dir} -- not implemented yet"
                ));
            }
        }
    }
    if !changed {
        return Ok(None);
    }
    let mut f = faces[0].clone();
    f.surface.knots = knots;
    Ok(Some(Geometry::Brep {
        faces: vec![f],
        edges: Vec::new(),
    }))
}

impl App {
    /// A typed answer at the direction step: Enter is Both.
    pub(super) fn uniform_uv_typed(&mut self, text: &str) -> Changed {
        if text.is_empty() {
            return self.uniform_uv_apply("Both");
        }
        self.curve_tool_say(
            format!("{NAME}: answer U, V or Both, not \"{text}\""),
            false,
        )
    }

    /// Every chosen surface made uniform in `opt`'s directions, as ONE Undo record; any
    /// object that cannot be refuses the whole run by name.
    pub(super) fn uniform_uv_apply(&mut self, opt: &str) -> Changed {
        debug_assert_eq!(self.xf().kind, Kind::MakeUniformUV);
        let dirs = directions(opt);
        let ids = self.xf().set.clone();
        let mut made: Vec<([u8; 16], Geometry)> = Vec::new();
        let mut unchanged = 0usize;
        for id in &ids {
            let label = self.label_of(*id);
            let Some(g) = self.geometry_of(*id) else {
                continue;
            };
            match made_uniform(&g, dirs) {
                Ok(Some(n)) => made.push((id.0, n)),
                Ok(None) => unchanged += 1,
                Err(e) => {
                    return self
                        .curve_tool_end(format!("{NAME}: '{label}' {e}; nothing changed"), false)
                }
            }
        }
        if made.is_empty() {
            return self.curve_tool_end(
                format!("{NAME}: {unchanged} surface(s) already uniform; nothing changed"),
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
            Ok(n) => {
                let mut m = format!("Made {n} surface(s) uniform in {opt}");
                if unchanged > 0 {
                    m += &format!("; {unchanged} already uniform");
                }
                self.curve_tool_end(m, true)
            }
            Err(e) => self.curve_tool_end(format!("{NAME}: {e}"), false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::super::tests::{app, typed};
    use super::*;
    use crate::document::Face;

    /// 6 x 3 control points, cubic in U with uneven knots 3, 7 on [2, 8]; quadratic in V
    /// with an uneven interior knot 0.2 on [0, 1].
    fn uneven() -> NurbsSurface {
        NurbsSurface {
            order: [4, 3],
            count: [6, 4],
            knots: [
                vec![2.0, 2.0, 2.0, 3.0, 7.0, 8.0, 8.0, 8.0],
                vec![0.0, 0.0, 0.2, 1.0, 1.0],
            ],
            cvs: (0..6)
                .flat_map(|i| {
                    (0..4).flat_map(move |j| {
                        [f64::from(i), f64::from(j), f64::from((i * i + j) % 5), 1.0]
                    })
                })
                .collect(),
            rational: false,
        }
    }

    fn face(s: NurbsSurface) -> Geometry {
        Geometry::Brep {
            faces: vec![Face {
                surface: s,
                planar: false,
                outer_loop: Vec::new(),
                inner_loops: Vec::new(),
                uv_loops: Vec::new(),
            }],
            edges: Vec::new(),
        }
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
    fn log(a: &App) -> String {
        a.hud.cmd.transcript().join("\n")
    }
    fn said(a: &App, text: &str) -> bool {
        a.hud.cmd.transcript().iter().any(|l| l.contains(text))
            || a.prompts_seen.iter().any(|l| l.contains(text))
    }

    const U: [f64; 8] = [2.0, 2.0, 2.0, 4.0, 6.0, 8.0, 8.0, 8.0];
    const V: [f64; 5] = [0.0, 0.0, 0.5, 1.0, 1.0];

    /// Direction=U makes only U uniform: V knots, control points and degrees are the
    /// input's; one Undo record; Undo restores the original exactly.
    #[test]
    fn u_only_changes_u_knots_and_undo_restores() {
        let mut a = app();
        a.history.add(&mut a.scene.doc, face(uneven())).unwrap();
        a.scene.rebuild();
        let n = undos(&a);
        a.scene.selected = vec![0];
        typed(&mut a, "MakeUniformUV\n");
        assert!(a.crv_tool.is_some(), "asking the direction: {}", log(&a));
        typed(&mut a, "U\n");
        let s = surface(&a, 0);
        assert_eq!(s.knots[0], U, "{}", log(&a));
        assert_eq!(s.knots[1], uneven().knots[1], "V untouched");
        assert_eq!(
            (s.order, s.count, &s.cvs),
            (uneven().order, uneven().count, &uneven().cvs)
        );
        assert_eq!(undos(&a), n + 1);
        assert!(said(&a, "Made 1 surface(s) uniform in U"));
        typed(&mut a, "Undo\n");
        assert_eq!(surface(&a, 0), uneven());
    }

    /// Enter is Both: both knot vectors uniform; running it again changes nothing and
    /// leaves no Undo record.
    #[test]
    fn enter_is_both_and_a_uniform_surface_is_left_alone() {
        let mut a = app();
        a.history.add(&mut a.scene.doc, face(uneven())).unwrap();
        a.scene.rebuild();
        a.scene.selected = vec![0];
        typed(&mut a, "MakeUniformUV\n\n");
        let s = surface(&a, 0);
        assert_eq!(
            (&s.knots[0][..], &s.knots[1][..]),
            (&U[..], &V[..]),
            "{}",
            log(&a)
        );
        let n = undos(&a);
        a.scene.selected = vec![0];
        typed(&mut a, "MakeUniformUV\nBoth\n");
        assert!(
            said(&a, "1 surface(s) already uniform; nothing changed"),
            "{}",
            log(&a)
        );
        assert_eq!(undos(&a), n);
    }

    /// A curve or a trimmed surface in the set refuses the whole run by name.
    #[test]
    fn curves_and_trimmed_surfaces_refuse_the_run() {
        let mut a = app();
        a.history.add(&mut a.scene.doc, face(uneven())).unwrap();
        a.scene.rebuild();
        typed(&mut a, "Line\n0,0,0\n5,0,0\n");
        let n = undos(&a);
        a.scene.selected = vec![0, 1];
        typed(&mut a, "MakeUniformUV\nV\n");
        assert!(
            said(&a, "is a curve -- use MakeUniform; nothing changed"),
            "{}",
            log(&a)
        );
        assert_eq!(surface(&a, 0), uneven());
        assert_eq!(undos(&a), n);
        let Geometry::Brep { mut faces, edges } = face(uneven()) else {
            unreachable!()
        };
        faces[0].uv_loops = vec![Vec::new()];
        let t = Geometry::Brep { faces, edges };
        assert!(made_uniform(&t, &[0])
            .unwrap_err()
            .contains("trimmed surfaces and polysurfaces are not implemented yet"));
    }
}
