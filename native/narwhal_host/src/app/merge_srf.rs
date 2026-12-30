// SPDX-License-Identifier: GPL-3.0-or-later
//! MergeSrf (#1214): two untrimmed surfaces that share an edge as one surface. The geometry is
//! `narwhal_pure_core::merge_srf`; the prompts run with the curve tools (`curves1`).
//!
//! MEASURED (help): the seam option is called Roundness.
//! OURS: `Smooth` starts at No, so that the surfaces stay as they are, `Roundness` at 1 and
//! `Tolerance` at the document's.
use super::effects_curves::surface_made;
use super::{App, Changed};
use crate::document::{Geometry, NurbsSurface};
use narwhal_host_document as hd;
use narwhal_pure_core::coords_message::py_format_g as shown;
use narwhal_pure_core::merge_srf::{self, Refused, Report};

const NAME: &str = "MergeSrf";

#[derive(Clone, Copy)]
pub(super) struct Session {
    smooth: bool,
    blend: f64,
    /// `None`: the document's.
    tolerance: Option<f64>,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            smooth: false,
            blend: 1.0,
            tolerance: None,
        }
    }
}

impl Session {
    /// The options; `document` is the document's tolerance.
    pub(super) fn shown(&self, document: f64) -> Vec<String> {
        let mut out = vec![format!("Smooth={}", if self.smooth { "Yes" } else { "No" })];
        if self.smooth {
            out.push(format!("Roundness={}", shown(self.blend)));
        }
        out.push(format!(
            "Tolerance={}",
            shown(self.tolerance.unwrap_or(document))
        ));
        out
    }

    /// Sets an option; `Smooth` without a value takes the other one. `document` is the
    /// document's tolerance, the least `Tolerance` can be.
    pub(super) fn set(
        &mut self,
        option: &str,
        value: Option<&str>,
        document: f64,
    ) -> Result<(), String> {
        let number = value.and_then(|v| v.trim().parse::<f64>().ok());
        match option {
            "Roundness" => match number {
                Some(b) if (0.0..=1.0).contains(&b) => self.blend = b,
                _ => return Err("Roundness must be a number from 0 to 1".into()),
            },
            // MEASURED (help): a value less than the absolute tolerance is not acceptable.
            "Tolerance" => match number {
                Some(t) if t > 0.0 && t < document => {
                    return Err(format!(
                        "Tolerance must be at least the document's tolerance, {}",
                        shown(document)
                    ))
                }
                Some(t) if t > 0.0 && t.is_finite() => self.tolerance = Some(t),
                _ => return Err("Tolerance must be a number above 0".into()),
            },
            _ => {
                let v = value.map(str::to_ascii_lowercase);
                let is = |name: &str, v: &str| !v.is_empty() && name.starts_with(v);
                self.smooth = match v.as_deref() {
                    None => !self.smooth,
                    Some(v) if is("yes", v) => true,
                    Some(v) if is("no", v) => false,
                    Some(_) => return Err("Smooth must be Yes or No".into()),
                };
            }
        }
        Ok(())
    }
}

impl App {
    /// The first surface joined to the second in place of both, on the first one's layer, as
    /// ONE Undo record.
    pub(super) fn merge_surfaces(&mut self, ids: &[hd::Id], session: Session) -> Changed {
        let merged = self.merged_surface(ids, session).and_then(|(s, report)| {
            let names: Vec<String> = ids.iter().filter_map(|i| self.display_name(*i)).collect();
            let made = vec![(surface_made(s)?, self.layer_id_of(ids[0]))];
            let new = self.commit_exact_layered(NAME, &names, made)?;
            Ok((new, report))
        });
        match merged {
            Ok((new, report)) => {
                let mut line = format!("{NAME}: merged 2 surfaces into {}", new.join(" "));
                if report.gap > 1e-9 {
                    line += &format!("; the edges were up to {} apart", shown(report.gap));
                }
                if report.moved > 0.0 {
                    line += &format!(
                        "; control points beside the seam moved by up to {} for Smooth",
                        shown(report.moved)
                    );
                }
                self.curve_tool_end(line, true)
            }
            Err(e) => self.curve_tool_end(format!("{NAME}: {e}; nothing changed"), false),
        }
    }

    fn merged_surface(
        &self,
        ids: &[hd::Id],
        session: Session,
    ) -> Result<(NurbsSurface, Report), String> {
        let [a, b] = ids else {
            return Err("select two surfaces".into());
        };
        if a == b {
            return Err("select two different surfaces".into());
        }
        let read = |id: &hd::Id| {
            let name = self.label_of(*id);
            if self.scene.doc.locked.contains(&id.0) {
                return Err(format!("'{name}' is locked"));
            }
            match self.geometry_of(*id) {
                Some(Geometry::Brep { mut faces, edges })
                    if crate::authority::surface_object(&faces, &edges) =>
                {
                    let s = faces.remove(0).surface;
                    Ok(merge_srf::Surface {
                        order: s.order,
                        count: s.count,
                        knots: s.knots,
                        cvs: s.cvs,
                        rational: s.rational,
                    })
                }
                _ => Err(format!(
                    "'{name}' is not one untrimmed surface; trimmed surfaces, polysurfaces and \
                     solids are not implemented yet"
                )),
            }
        };
        let tolerance = session.tolerance.unwrap_or_else(|| self.model_tolerance());
        let smooth = session.smooth.then_some(session.blend);
        let (s, report) =
            merge_srf::merge(&read(a)?, &read(b)?, tolerance, smooth).map_err(|e| match e {
                Refused::Invalid => "a surface has invalid data".to_string(),
                Refused::Apart(d) => format!(
                    "the surfaces share no whole edge; the corners of their nearest edges are {} \
                     apart",
                    shown(d)
                ),
                Refused::Unlike(d) => format!(
                    "the nearest edges meet at their corners but do not match between them; they \
                     differ by up to {}",
                    shown(d)
                ),
                Refused::Weights => "the weights beside the seam differ along it, so it cannot \
                                     be made smooth; Smooth=No merges them as they are"
                    .into(),
                Refused::Fold => "the surfaces fold back on each other at the seam, so it cannot \
                                  be made smooth; Smooth=No merges them as they are"
                    .into(),
            })?;
        let s = NurbsSurface {
            order: s.order,
            count: s.count,
            knots: s.knots,
            cvs: s.cvs,
            rational: s.rational,
        };
        Ok((s, report))
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;
    use crate::document::Face;

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    fn steps(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    fn needs_opennurbs() {
        assert!(
            hd::opennurbs_available(),
            "this test needs the openNURBS document and must not skip"
        );
    }

    fn surface(a: &App, k: usize) -> NurbsSurface {
        match &a.scene.doc.objects[k].geometry {
            Geometry::Brep { faces, .. } => faces[0].surface.clone(),
            g => panic!("not a surface: {g:?}"),
        }
    }

    /// A rectangle from `x0` at height 0 to `x1` at height `z`, 3 wide.
    fn add(a: &mut App, x0: f64, x1: f64, z: f64) -> String {
        a.ensure_authority().unwrap();
        let surface = NurbsSurface {
            order: [2, 2],
            count: [2, 2],
            knots: [vec![0., 1.], vec![0., 1.]],
            cvs: vec![x0, 0., 0., 1., x0, 3., 0., 1., x1, 0., z, 1., x1, 3., z, 1.],
            rational: false,
        };
        let face = Face {
            surface,
            planar: false,
            outer_loop: Vec::new(),
            inner_loops: Vec::new(),
            uv_loops: Vec::new(),
        };
        let (faces, edges) = (vec![face], Vec::new());
        let id = a
            .history
            .add(&mut a.scene.doc, Geometry::Brep { faces, edges })
            .unwrap();
        a.scene.rebuild();
        a.scene.selected.clear();
        id
    }

    /// Two squares become one rectangle on the first pick's layer; one Undo brings both back.
    #[test]
    fn merge_srf_makes_one_surface_on_the_first_picks_layer() {
        needs_opennurbs();
        let mut a = app();
        let one = add(&mut a, 0., 3., 0.);
        let authority = a.history.authority.as_mut().unwrap();
        let other = hd::Layer {
            id: hd::Id::new_random(),
            name: "Other".into(),
            ..authority.doc.layers()[0].clone()
        };
        let other = authority.step("Layer", |t| t.add_layer(other)).unwrap();
        authority.set_current_layer(other).unwrap();
        let two = add(&mut a, 3., 6., 0.);
        let layers: Vec<_> = (0..2)
            .map(|k| a.layer_id_of(hd::Id(a.scene.doc.objects[k].id)))
            .collect();
        assert_ne!(layers[0], layers[1]);
        let (before, n) = ([surface(&a, 0), surface(&a, 1)], steps(&a));
        for (names, layer) in [([&one, &two], layers[0]), ([&two, &one], layers[1])] {
            typed(&mut a, "MergeSrf\n");
            assert_eq!(
                a.curve_tool_prompt().unwrap(),
                "Select two surfaces to merge ( Smooth=No  Tolerance=0.01 ):"
            );
            typed(&mut a, &format!("{} {}\n", names[0], names[1]));
            assert!(a.crv_tool.is_none());
            assert_eq!(a.scene.doc.objects.len(), 1, "{}", last(&a));
            assert_eq!(steps(&a), n + 1);
            assert_eq!(a.layer_id_of(hd::Id(a.scene.doc.objects[0].id)), layer);
            let s = surface(&a, 0);
            assert_eq!(s.count, [3, 2]);
            let x: Vec<f64> = s.cvs.chunks(4).map(|h| h[0]).collect();
            let y: Vec<f64> = s.cvs.chunks(4).map(|h| h[1]).collect();
            let span = |v: &[f64]| {
                v.iter().fold(f64::MIN, |m, x| m.max(*x))
                    - v.iter().fold(f64::MAX, |m, x| m.min(*x))
            };
            assert_eq!((span(&x), span(&y)), (6.0, 3.0));
            assert!(last(&a).starts_with("MergeSrf: merged 2 surfaces into "));
            a.refresh_display().unwrap();
            assert_eq!(surface(&a, 0), s, "stored as drawn");
            typed(&mut a, "Undo\n");
            assert_eq!([surface(&a, 0), surface(&a, 1)], before);
        }
        // Selected first, it runs at once.
        a.scene.selected = vec![0, 1];
        typed(&mut a, "MergeSrf\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
    }

    /// Smooth and Roundness move the points beside the seam, and the message says how far.
    #[test]
    fn merge_srf_smooth_and_blend_change_the_seam() {
        needs_opennurbs();
        // In x and z beside the seam: by hand from the corner at (3, 0).
        for (options, order, beside, said) in [
            ("", 2, [0.0, 0.0], ""),
            ("Smooth=Yes\n", 3, [2.25, -0.75], "moved by up to 1.06066"),
            (
                "Smooth\nRoundness=0.5\n",
                3,
                [1.875, -0.375],
                "moved by up to 0.53033",
            ),
        ] {
            let mut a = app();
            let ids = [add(&mut a, 0., 3., 0.), add(&mut a, 3., 3., 3.)];
            typed(&mut a, "MergeSrf\n");
            typed(&mut a, options);
            typed(&mut a, &format!("{} {}\n", ids[0], ids[1]));
            let s = surface(&a, 0);
            assert_eq!(s.order[0], order, "{}", last(&a));
            let k = if order == 3 { 8 } else { 0 };
            assert!((s.cvs[k] - beside[0]).abs() < 1e-12, "{:?}", s.cvs);
            assert!((s.cvs[k + 2] - beside[1]).abs() < 1e-12, "{:?}", s.cvs);
            assert!(last(&a).contains(said), "{}", last(&a));
            assert_eq!(last(&a).contains("moved"), order == 3);
        }
    }

    #[test]
    fn merge_srf_refuses_by_name_without_a_change() {
        let mut a = app();
        let ids = [
            add(&mut a, 0., 3., 0.),
            add(&mut a, 3.5, 6., 0.),
            add(&mut a, 3., 1., 0.),
        ];
        typed(&mut a, "Line\n20,0,0\n30,0,0\n");
        a.scene.selected.clear();
        let line = a.scene.doc.objects[3].id_string();
        let n = steps(&a);
        for (options, names, message) in [
            (
                "",
                vec![&ids[0], &ids[1]],
                "their nearest edges are 0.5 apart",
            ),
            ("Tolerance=0.4\n", vec![&ids[0], &ids[1]], "are 0.5 apart"),
            ("Smooth=Yes\n", vec![&ids[0], &ids[2]], "fold back"),
            ("", vec![&ids[0], &line], "is not one untrimmed surface"),
            ("", vec![&ids[0]], "select two surfaces"),
            ("", vec![&ids[0], &ids[0]], "select two different surfaces"),
        ] {
            let names: Vec<&str> = names.into_iter().map(String::as_str).collect();
            typed(&mut a, &format!("MergeSrf\n{options}{}\n", names.join(" ")));
            assert!(last(&a).contains(message), "{message}: {}", last(&a));
            assert!(last(&a).ends_with("nothing changed"));
            assert_eq!((steps(&a), a.scene.doc.objects.len()), (n, 4));
            assert!(a.crv_tool.is_none());
        }
        a.scene.doc.locked.insert(a.scene.doc.objects[1].id);
        typed(&mut a, &format!("MergeSrf\n{} {}\n", ids[0], ids[1]));
        assert!(last(&a).contains("is locked"), "{}", last(&a));
        a.scene.doc.locked.clear();
        typed(&mut a, "MergeSrf\nSmooth=Maybe\n");
        assert_eq!(last(&a), "Smooth must be Yes or No");
        typed(&mut a, "Smooth=Yes\nRoundness=2\n");
        assert_eq!(last(&a), "Roundness must be a number from 0 to 1");
        typed(&mut a, "Tolerance=-1\n");
        assert_eq!(last(&a), "Tolerance must be a number above 0");
        let document = a.model_tolerance();
        typed(&mut a, &format!("Tolerance={}\n", document / 2.0));
        assert_eq!(
            last(&a),
            format!(
                "Tolerance must be at least the document's tolerance, {}",
                shown(document)
            )
        );
        typed(&mut a, &format!("Tolerance={document}\n"));
        let prompt = a.curve_tool_prompt().unwrap();
        assert!(
            prompt.contains(&format!("Tolerance={}", shown(document))),
            "{prompt}"
        );
        assert_eq!(steps(&a), n);
        // A tolerance above the gap takes them, and the gap is told.
        typed(&mut a, "Smooth=No\nTolerance=0.6\n");
        typed(&mut a, &format!("{} {}\n", ids[0], ids[1]));
        assert_eq!(a.scene.doc.objects.len(), 3, "{}", last(&a));
        assert!(last(&a).contains("up to 0.5 apart"), "{}", last(&a));
    }
}
