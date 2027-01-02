// SPDX-License-Identifier: GPL-3.0-or-later
//! Boolean2Objects (#1220): two solids, the result chosen by cycling.
//!
//! MEASURED (help): select two objects; clicking in the viewport cycles the result
//! through Union, A - B, B - A, Intersection and the inverse intersection ((A - B) and
//! (B - A) as separate solids); option DeleteInput.
//!
//! Every result is the exact OCCT Boolean (`exact::boolean`, recorded as a recipe tree)
//! built when it is accepted -- on the exact worker in a live session -- and committed as
//! ONE Undo step. OURS (flagged): Enter accepts; a typed `Next` cycles too (the command
//! line and AI clients have no viewport click); DeleteInput defaults to Yes; only exact
//! solids are accepted; the result shown is previewed as the wires (edges) of its exact
//! Boolean, display only (reference help: the preview updates as the result cycles); a
//! result that cannot be built shows no preview and is reported when accepted; an empty
//! result is refused by name and nothing changes;
//! Esc changes nothing.
use super::boolean_bg::{Build, Built, HostCmd};
use super::{App, Changed};
use crate::document::Geometry;
use crate::exact::Source;

/// The results in cycling order (MEASURED order).
pub(super) const RESULTS: [&str; 5] = [
    "Union",
    "AMinusB",
    "BMinusA",
    "Intersection",
    "InverseIntersection",
];

/// The exact Booleans of result `k` of solids `a` and `b`: each a non-empty solid.
pub(super) fn results(k: usize, a: &Source, b: &Source) -> Result<Vec<Source>, String> {
    let runs: Vec<(&str, [&Source; 2])> = match k % RESULTS.len() {
        0 => vec![("UNION", [a, b])],
        1 => vec![("DIFFERENCE", [a, b])],
        2 => vec![("DIFFERENCE", [b, a])],
        3 => vec![("INTERSECTION", [a, b])],
        _ => vec![("DIFFERENCE", [a, b]), ("DIFFERENCE", [b, a])],
    };
    runs.into_iter()
        .map(|(op, pair)| {
            let s = crate::exact::boolean(op, &pair)?;
            let d = crate::exact::tessellate("Boolean2Objects", &s, 1.0)?;
            if d.faces.is_empty() {
                return Err(format!(
                    "the {} result is empty",
                    RESULTS[k % RESULTS.len()]
                ));
            }
            Ok(s)
        })
        .collect()
}

impl App {
    /// Builds the preview wires of the result shown when the cycle has moved on (the
    /// exact Boolean, tessellated for display only; no document change, no Undo).
    pub(super) fn b2_refresh_preview(&mut self) {
        let Some(p) = self.annotating.as_ref() else {
            return;
        };
        if p.objects.len() != 2 || p.b2_preview.as_ref().is_some_and(|(k, _)| *k == p.cycle) {
            return;
        }
        let (k, names) = (p.cycle, [p.objects[0].clone(), p.objects[1].clone()]);
        let wires = (|| -> Result<Vec<Vec<crate::tess::P3>>, String> {
            let (a, _) = self.b2_solid(&names[0])?;
            let (b, _) = self.b2_solid(&names[1])?;
            let mut wires = Vec::new();
            for s in results(k, &a, &b)? {
                let d = crate::exact::tessellate("Boolean2Objects", &s, 1e-3)?;
                wires.extend(
                    d.edges
                        .into_iter()
                        .zip(d.edge_seams)
                        .filter(|(_, seam)| !seam)
                        .map(|(e, _)| e),
                );
            }
            Ok(wires)
        })()
        .unwrap_or_default();
        if let Some(p) = self.annotating.as_mut() {
            p.b2_preview = Some((k, wires));
        }
    }

    /// The preview wires of the result shown (empty outside Boolean2Objects).
    pub(super) fn b2_preview_wires(&self) -> Vec<Vec<crate::tess::P3>> {
        self.annotating
            .as_ref()
            .and_then(|p| p.b2_preview.as_ref())
            .filter(|(k, _)| Some(*k) == self.annotating.as_ref().map(|p| p.cycle))
            .map(|(_, w)| w.clone())
            .unwrap_or_default()
    }

    /// The next result in the cycle (a viewport click, or a typed `Next`).
    pub(super) fn b2_next(&mut self) -> Changed {
        self.annotation_cycle();
        Changed {
            redraw: true,
            ..Default::default()
        }
    }

    /// The exact solid named `name`, or why it is refused.
    pub(super) fn b2_solid(&self, name: &str) -> Result<(Source, [u8; 4]), String> {
        let o = self
            .scene
            .doc
            .objects
            .iter()
            .find(|o| o.id_string() == name)
            .ok_or_else(|| format!("{name}: no longer in the document"))?;
        match &o.geometry {
            Geometry::Solid(s) => Ok((s.clone(), crate::edit::DEFAULT_COLOR)),
            _ => Err(
                "only exact solids can be combined yet (surfaces, meshes and \
                      openNURBS breps are not implemented yet)"
                    .into(),
            ),
        }
    }

    /// Builds result `k` of the two named solids (now, or on a worker), ONE Undo step.
    pub(super) fn b2_make(
        &mut self,
        names: [String; 2],
        k: usize,
        delete: bool,
    ) -> Result<Changed, String> {
        let (a, color) = self.b2_solid(&names[0])?;
        let (b, _) = self.b2_solid(&names[1])?;
        let remove = if delete { names.to_vec() } else { Vec::new() };
        let build: Build = Box::new(move || {
            Ok(Built {
                made: results(k, &a, &b)?
                    .into_iter()
                    .map(Geometry::Solid)
                    .collect(),
                remove,
                color,
                extra: None,
                suffix: None,
            })
        });
        if self.host_job_allowed() {
            if self.spawn_host_effect(build, HostCmd::Boolean2Objects) {
                self.hud
                    .cmd
                    .message("Boolean2Objects: computing the exact Boolean... (Esc cancels)");
                return Ok(Changed {
                    redraw: true,
                    ..Default::default()
                });
            }
            return Err("no worker thread could start".into());
        }
        Ok(self.b2_publish(build(), Vec::new(), None))
    }

    /// Commits the accepted result (from the worker or inline) as ONE Undo step.
    pub(super) fn b2_publish(
        &mut self,
        built: Result<Built, String>,
        prepared: Vec<(Source, narwhal_host_document::PreparedObject)>,
        display: Option<crate::exact::Prepared>,
    ) -> Changed {
        let r = built.and_then(|b| self.publish_built(b, prepared, display));
        self.scene.rebuild();
        self.scene.selected.clear();
        self.hud.cmd.message(match r {
            Ok((names, _)) => format!("Created {names}"),
            Err(e) => format!("Boolean2Objects: {e}. Nothing changed."),
        });
        self.sync();
        Changed {
            redraw: true,
            geometry: true,
            upload: true,
        }
    }
}

#[cfg(all(test, feature = "exact"))]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;

    fn volumes(a: &App) -> Vec<f64> {
        let mut v: Vec<f64> = a
            .scene
            .doc
            .objects
            .iter()
            .filter_map(|o| match &o.geometry {
                Geometry::Solid(s) => Some(
                    crate::exact::inspect_brep(&crate::exact::brep_bytes(s).unwrap())
                        .unwrap()
                        .volume,
                ),
                _ => None,
            })
            .collect();
        v.sort_by(f64::total_cmp);
        v
    }

    /// Box A [0,2]^2 x [0,1] (volume 4) and box B [1,4] x [0,2] x [0,1] (6), overlapping
    /// in 2: Union 8, A - B 2, B - A 4, Intersection 2, inverse two solids 2 and 4; a sixth
    /// cycle wraps to Union. Each accepted result is ONE Undo step and DeleteInput=Yes
    /// removes both boxes; Esc changes nothing.
    #[test]
    fn cycling_gives_each_exact_result() {
        let want: [&[f64]; 6] = [&[8.0], &[2.0], &[4.0], &[2.0], &[2.0, 4.0], &[8.0]];
        for (k, want) in want.iter().enumerate() {
            let mut a = app();
            typed(&mut a, "Box\n0,0,0\n2,2,0\n1\n");
            typed(&mut a, "Box\n1,0,0\n4,2,0\n1\n");
            assert_eq!(volumes(&a).len(), 2);
            let n = a.history.authority.as_ref().unwrap().doc.undo_count();
            a.scene.selected = vec![0, 1];
            typed(&mut a, "Boolean2Objects\n");
            for _ in 0..k {
                typed(&mut a, "Next\n");
            }
            let shown = RESULTS[k % RESULTS.len()];
            assert!(
                a.hud.cmd.transcript().last().unwrap().contains(shown),
                "{:?}",
                a.hud.cmd.transcript()
            );
            typed(&mut a, "\n");
            let v = volumes(&a);
            assert_eq!(v.len(), want.len(), "{k}: {:?}", a.hud.cmd.transcript());
            for (got, w) in v.iter().zip(want.iter()) {
                assert!((got - w).abs() < 1e-9, "{k}: {got} vs {w}");
            }
            assert_eq!(
                a.history.authority.as_ref().unwrap().doc.undo_count(),
                n + 1
            );
        }
        // Esc changes nothing; DeleteInput=No keeps the inputs.
        let mut a = app();
        typed(&mut a, "Box\n0,0,0\n2,2,0\n1\n");
        typed(&mut a, "Box\n1,0,0\n4,2,0\n1\n");
        a.scene.selected = vec![0, 1];
        typed(&mut a, "Boolean2Objects\nNext\n");
        a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
        let near = |v: Vec<f64>, w: &[f64]| {
            v.len() == w.len() && v.iter().zip(w).all(|(a, b)| (a - b).abs() < 1e-9)
        };
        assert!(near(volumes(&a), &[4.0, 6.0]));
        a.scene.selected = vec![0, 1];
        typed(&mut a, "Boolean2Objects\nDeleteInput=No\n\n");
        assert_eq!(volumes(&a).len(), 3, "{:?}", a.hud.cmd.transcript());
        // Disjoint boxes: an empty intersection is refused, nothing changes.
        let mut b = app();
        typed(&mut b, "Box\n0,0,0\n1,1,0\n1\n");
        typed(&mut b, "Box\n5,0,0\n6,1,0\n1\n");
        b.scene.selected = vec![0, 1];
        typed(&mut b, "Boolean2Objects\nNext\nNext\nNext\n\n");
        assert!(
            near(volumes(&b), &[1.0, 1.0]),
            "{:?}",
            b.hud.cmd.transcript()
        );
        assert!(
            b.hud
                .cmd
                .transcript()
                .iter()
                .any(|l| l.contains("Nothing changed")),
            "{:?}",
            b.hud.cmd.transcript()
        );
    }

    /// The result shown is previewed as the edges of its exact Boolean: Union spans
    /// x 0..4, after Next A - B spans x 0..1; after Esc there is no preview. Display only:
    /// the document and its Undo history do not change while cycling.
    #[test]
    fn the_result_shown_is_previewed() {
        let mut a = app();
        typed(&mut a, "Box\n0,0,0\n2,2,0\n1\n");
        typed(&mut a, "Box\n1,0,0\n4,2,0\n1\n");
        let n = a.history.authority.as_ref().unwrap().doc.undo_count();
        a.scene.selected = vec![0, 1];
        typed(&mut a, "Boolean2Objects\n");
        let span = |a: &App| {
            let w = a.b2_preview_wires();
            assert!(!w.is_empty(), "{:?}", a.hud.cmd.transcript());
            w.iter()
                .flatten()
                .fold((f64::MAX, f64::MIN), |(lo, hi), p| {
                    (lo.min(p[0]), hi.max(p[0]))
                })
        };
        let near = |(lo, hi): (f64, f64), w: (f64, f64)| {
            (lo - w.0).abs() < 1e-6 && (hi - w.1).abs() < 1e-6
        };
        assert!(near(span(&a), (0.0, 4.0)), "{:?}", span(&a));
        typed(&mut a, "Next\n");
        assert!(near(span(&a), (0.0, 1.0)), "{:?}", span(&a));
        assert_eq!(volumes(&a).len(), 2);
        assert_eq!(a.history.authority.as_ref().unwrap().doc.undo_count(), n);
        a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
        assert!(a.b2_preview_wires().is_empty());
    }
}
