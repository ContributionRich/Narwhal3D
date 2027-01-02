// SPDX-License-Identifier: GPL-3.0-or-later
//! ChainEdges of Sweep1 and Sweep2 (#55) and of Pipe (#60): a rail made of several edges of one object. A
//! click takes the edge and those that go on from it (`narwhal_pure_core::curve_chain::path`),
//! Enter ends the rail. The edges are joined exactly into one curve for that command only; no
//! curve is added to the document.
//!
//! OURS: where several edges go on the rail takes the straightest, and it ends where two are
//! equally straight; a click on a chosen edge leaves that edge out again.
use super::effects_sweeps::Picked;
use super::{App, Changed};
use crate::document::{Geometry, NurbsCurve};
use narwhal_command_core::surface_cmds::EDGE_CHAIN_SEPARATOR;
use narwhal_pure_core::curve_chain::{path, Ends};
use narwhal_pure_core::merge_curves::Curve;

/// The one exact curve through the edges that `name` lists.
pub(super) fn joined(name: &str, picked: &Picked) -> Result<NurbsCurve, String> {
    let edges = name
        .split(EDGE_CHAIN_SEPARATOR)
        .map(|n| picked.get(n).cloned())
        .collect::<Option<Vec<_>>>()
        .ok_or("an edge of the rail is no longer there")?;
    if let [one] = edges.as_slice() {
        return Ok(one.clone());
    }
    let tolerance = crate::commands::DOCUMENT_TOLERANCE;
    match super::effects_curves::join_all(&edges, tolerance)? {
        Some((Geometry::Curve(c), _)) => Ok(c),
        _ => Err(format!(
            "the {} edges of the rail do not form one chain",
            edges.len()
        )),
    }
}

impl App {
    /// A click at the ChainEdges prompt on the edge `picked` (`<object>#edge<k>`).
    pub(super) fn pick_edge_chain(
        &mut self,
        picked: String,
        curve: NurbsCurve,
        (tangent, leave): (bool, [bool; 2]),
    ) -> Changed {
        let held = |a: &App, n: &String| a.runner.selection.contains(n);
        if held(self, &picked) {
            self.runner.selection.retain(|n| *n != picked);
            self.hud.cmd.message("Edge left out of the rail");
        } else {
            let before = self.runner.selection.len();
            self.picked_edge_curves.insert(picked.clone(), curve);
            self.runner.selection.push(picked.clone());
            for (name, c) in self.edges_from(&picked, tangent, leave) {
                if !held(self, &name) {
                    self.picked_edge_curves.insert(name.clone(), c);
                    self.runner.selection.push(name);
                }
            }
            let n = self.runner.selection.len() - before;
            let s = if n == 1 { "" } else { "s" };
            self.hud
                .cmd
                .message(format!("{n} edge{s} added to the rail"));
        }
        self.sync();
        Changed {
            redraw: true,
            upload: true,
            ..Default::default()
        }
    }

    /// The edges of the same object that go on from `picked`, by their names.
    fn edges_from(
        &self,
        picked: &str,
        tangent: bool,
        leave: [bool; 2],
    ) -> Vec<(String, NurbsCurve)> {
        let Some((owner, Ok(seed))) = picked
            .split_once("#edge")
            .map(|(o, k)| (o, k.parse::<usize>()))
        else {
            return Vec::new();
        };
        let object = self
            .scene
            .doc
            .objects
            .iter()
            .find(|o| o.id_string() == owner);
        let edges = match object.map(|o| &o.geometry) {
            Some(Geometry::Brep { edges, .. }) => edges.clone(),
            Some(Geometry::Solid(src)) => crate::exact::edge_curves(src).unwrap_or_default(),
            _ => return Vec::new(),
        };
        let ends: Vec<Option<Ends>> = edges
            .iter()
            .map(|c| {
                Ends::of(&Curve {
                    order: c.order,
                    knots: c.knots.clone(),
                    cvs: c.cvs.clone(),
                    rational: c.rational,
                })
            })
            .collect();
        let degrees = self
            .history
            .authority
            .as_ref()
            .map_or(1.0, |a| a.doc.angle_tolerance_degrees());
        let turn = tangent.then(|| degrees.to_radians());
        path(&ends, seed, self.model_tolerance(), turn, leave)
            .into_iter()
            .map(|k| (format!("{owner}#edge{k}"), edges[k].clone()))
            .collect()
    }
}

#[cfg(all(test, feature = "exact"))]
mod tests {
    use super::*;
    use crate::app::tests::{app, last, typed};

    fn said(a: &App) -> String {
        a.hud.cmd.transcript().join("\n")
    }

    fn undo_steps(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    fn id(a: &App, k: usize) -> String {
        a.scene.doc.objects[k].id_string()
    }

    fn click(a: &mut App, p: [f64; 3]) {
        a.sync();
        let cam = a.scene.views[a.scene.active].camera;
        let (x, y) = crate::snap::project(&cam, p).unwrap();
        a.click(x, y);
    }

    /// A wall 3 high over (-8,0) (0,0), the arc to (4,4) and the line on to (4,10), then to
    /// (10,16) round a corner: four faces, whose top edges are a smooth part of three and one
    /// more. The curves stay as objects 0 to 3; 4 is the wall, 5 the section.
    fn wall() -> App {
        let mut a = app();
        typed(
            &mut a,
            "Line\n-8,0,0\n0,0,0\nArc\n0,4,0\n0,0,0\n4,4,0\nLine\n4,4,0\n4,10,0\nLine\n4,10,0\n10,16,0\n",
        );
        for k in 0..4 {
            a.scene.selected.clear();
            let c = id(&a, k);
            typed(&mut a, &format!("ExtrudeCrv\n{c}\n3\n"));
        }
        let n: Vec<String> = (4..8).map(|k| id(&a, k)).collect();
        a.scene.selected.clear();
        typed(&mut a, &format!("Join\n{}\n\n", n.join("\n")));
        assert_eq!(a.scene.doc.objects.len(), 5, "{}", said(&a));
        typed(
            &mut a,
            "CPlane World Right\nCircle\n0,3\n0.5\nCPlane World Top\n",
        );
        a.scene.selected.clear();
        // Only the wall and the section, which stands at the start of its top edge.
        a.scene.doc.objects[5].geometry = match &a.scene.doc.objects[5].geometry {
            Geometry::Curve(c) => {
                let mut c = c.clone();
                c.cvs.chunks_exact_mut(4).for_each(|h| h[0] -= 8.0 * h[3]);
                Geometry::Curve(c)
            }
            other => panic!("{other:?}"),
        };
        a.scene.rebuild();
        a
    }

    fn edges(a: &App) -> usize {
        a.runner.selection.len()
    }

    /// Points of the tube round the smooth part of the top edge.
    fn tube() -> Vec<[f64; 3]> {
        let mut out = Vec::new();
        for k in 0..=12 {
            let t = f64::from(k) / 12.0;
            let (s, c) = (f64::from(k) * 0.9).sin_cos();
            let (side, up) = (0.5 * c, 3.0 + 0.5 * s);
            out.push([-8.0 + 8.0 * t, side, up]);
            out.push([4.0 - side, 4.0 + 6.0 * t, up]);
            let (sa, ca) = (t * std::f64::consts::FRAC_PI_2).sin_cos();
            let r = 4.0 - side;
            out.push([r * sa, 4.0 - r * ca, up]);
        }
        out
    }

    fn off(a: &App, points: &[[f64; 3]]) -> f64 {
        let Geometry::Solid(crate::exact::Source::Recipe(j)) =
            &a.scene.doc.objects.last().unwrap().geometry
        else {
            panic!("{}", said(a))
        };
        let bytes = crate::exact::replay(j).unwrap();
        crate::ai::reads::distances(&bytes, points)
            .unwrap()
            .into_iter()
            .fold(0.0, f64::max)
    }

    #[test]
    fn a_click_takes_the_smooth_chain_and_it_is_one_rail() {
        let mut a = wall();
        let (section, steps) = (id(&a, 5), undo_steps(&a));
        typed(&mut a, "Sweep1\nChainEdges\n");
        click(&mut a, [-3.0, 0.0, 3.0]);
        assert_eq!(edges(&a), 3, "{}", said(&a));
        assert!(
            last(&a).contains("3 edges added to the rail"),
            "{}",
            said(&a)
        );
        // They stay marked, and one can be left out and taken again.
        a.sync();
        assert!(!a.hud.marks.parts.is_empty());
        click(&mut a, [4.0, 7.0, 3.0]);
        assert_eq!(edges(&a), 2, "{}", said(&a));
        click(&mut a, [4.0, 7.0, 3.0]);
        assert_eq!(edges(&a), 3, "{}", said(&a));
        typed(&mut a, &format!("\n{section}\n\n"));
        assert!(last(&a).starts_with("Created "), "{}", said(&a));
        assert!(off(&a, &tube()) < 1e-6, "{}", off(&a, &tube()));
        // No curve is left behind, and one Undo takes the sweep back.
        assert_eq!((a.scene.doc.objects.len(), undo_steps(&a)), (7, steps + 1));
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 6);
    }

    #[test]
    fn the_options_say_how_far_the_chain_goes() {
        for (options, count) in [
            // Round the corner and on round the open border, back to the first.
            ("ChainContinuity=Position\nDirection=Forward\n", 10),
            ("Direction=Forward\n", 2),
            ("Direction=Backward\n", 2),
            ("Direction=Both\n", 3),
        ] {
            let mut a = wall();
            typed(&mut a, &format!("Sweep1\nChainEdges\n{options}"));
            // The middle edge of the smooth part.
            let m = 4.0 * std::f64::consts::FRAC_1_SQRT_2;
            click(&mut a, [m, 4.0 - m, 3.0]);
            assert_eq!(edges(&a), count, "{options} {}", said(&a));
        }
    }

    #[test]
    fn a_rail_ends_at_a_fork_and_gaps_are_refused() {
        let mut a = wall();
        let section = id(&a, 5);
        typed(&mut a, "Box\n-9,-9,0\n-5,-5,0\n2\n");
        let steps = undo_steps(&a);
        typed(&mut a, "Sweep1\nChainEdges\nChainContinuity=Position\n");
        // Three edges meet in every corner of a box.
        click(&mut a, [-7.0, -9.0, 2.0]);
        assert_eq!(edges(&a), 1, "{}", said(&a));
        // Edges of two objects are no rail, and the picks start again.
        click(&mut a, [-3.0, 0.0, 3.0]);
        typed(&mut a, "\n");
        assert!(
            last(&a).contains("the edges of one surface or solid"),
            "{}",
            said(&a)
        );
        typed(&mut a, "\u{1b}");
        a.scene.selected.clear();
        // Two edges with a gap between them.
        typed(&mut a, "Sweep1\nChainEdges\nDirection=Both\n");
        click(&mut a, [-3.0, 0.0, 3.0]);
        let m = 4.0 * std::f64::consts::FRAC_1_SQRT_2;
        click(&mut a, [m, 4.0 - m, 3.0]);
        assert_eq!(edges(&a), 2, "{}", said(&a));
        typed(&mut a, &format!("\n{section}\n\n"));
        assert!(last(&a).contains("do not form one chain"), "{}", said(&a));
        assert_eq!((a.scene.doc.objects.len(), undo_steps(&a)), (7, steps));
    }

    #[test]
    fn pipe_follows_a_chain_of_edges() {
        let mut a = wall();
        let (objects, steps) = (a.scene.doc.objects.len(), undo_steps(&a));
        // The smooth part of the top edge: a line of 8, a quarter circle of 4, a line of 6.
        let length = 14.0 + 2.0 * std::f64::consts::PI;
        typed(&mut a, "Pipe\nChainEdges\n");
        click(&mut a, [-3.0, 0.0, 3.0]);
        assert_eq!(edges(&a), 3, "{}", said(&a));
        // A radius halfway along the first line: the chain is the rail points are measured on.
        typed(&mut a, "\n0.5\n0.5\n-4,0,3\n0.6\n\n");
        assert!(last(&a).starts_with("Created "), "{}", said(&a));
        let recipe = |a: &App| -> serde_json::Value {
            match &a.scene.doc.objects.last().unwrap().geometry {
                Geometry::Solid(crate::exact::Source::Recipe(j)) => {
                    serde_json::from_str(j).unwrap()
                }
                _ => panic!("{}", said(a)),
            }
        };
        let at = recipe(&a)["stations"][0][0].as_f64().unwrap();
        // The chain may run either way along the edges.
        let (near, far) = (4.0 / length, 1.0 - 4.0 / length);
        assert!((at - near).abs().min((at - far).abs()) < 1e-9, "{at}");
        typed(&mut a, "Undo\n");
        a.scene.selected.clear();
        typed(&mut a, "Pipe\nChainEdges\n");
        click(&mut a, [-3.0, 0.0, 3.0]);
        typed(&mut a, "\n0.5\n0.5\n\n");
        assert!(off(&a, &tube()) < 1e-6, "{}", off(&a, &tube()));
        // Each edge gives its exact face, no curve is left behind, and it is one Undo step.
        let segments = recipe(&a)["rail"]["segments"].clone();
        let types: Vec<&str> = segments
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["ctype"].as_str().unwrap())
            .collect();
        assert_eq!(types, ["polyline", "arc", "polyline"]);
        assert_eq!(
            (a.scene.doc.objects.len(), undo_steps(&a)),
            (objects + 1, steps + 1)
        );
    }

    /// Reference help (Pipe): a closed curve takes one radius, and so does a closed chain.
    #[test]
    fn pipe_asks_one_radius_on_a_closed_chain_of_edges() {
        let mut a = app();
        typed(&mut a, "Box\n0,0,0\n8,6,0\n2\nPipe\nChainEdges\n");
        for p in [[4.0, 0.0, 2.0], [8.0, 3.0, 2.0], [4.0, 6.0, 2.0]] {
            click(&mut a, p);
        }
        assert_eq!(edges(&a), 3, "{}", said(&a));
        typed(&mut a, "\n");
        assert!(a.prompt().starts_with("Start radius"), "{}", a.prompt());
        typed(&mut a, "\u{1b}");
        a.scene.selected.clear();
        typed(&mut a, "Pipe\nChainEdges\n");
        for p in [
            [4.0, 0.0, 2.0],
            [8.0, 3.0, 2.0],
            [4.0, 6.0, 2.0],
            [0.0, 3.0, 2.0],
        ] {
            click(&mut a, p);
        }
        assert_eq!(edges(&a), 4, "{}", said(&a));
        typed(&mut a, "\n");
        assert!(a.prompt().starts_with("Radius <1.000>"), "{}", a.prompt());
        typed(&mut a, "0.5\n");
        let asked = a.prompt().to_string();
        assert!(asked.starts_with("Point for next radius"), "{asked}");
        typed(&mut a, "\n");
        assert!(last(&a).starts_with("Created "), "{}", said(&a));
        // Tubes round the middle of each edge.
        let round = [
            [4.0, 0.0, 2.5],
            [8.5, 3.0, 2.0],
            [4.0, 6.0, 1.5],
            [-0.5, 3.0, 2.0],
        ];
        assert!(off(&a, &round) < 1e-6, "{}", off(&a, &round));
    }

    #[test]
    fn pipe_takes_no_edge_without_chain_edges() {
        let mut a = wall();
        typed(&mut a, "Pipe\n");
        click(&mut a, [-3.0, 0.0, 3.0]);
        // The click takes the whole wall, as everywhere else.
        assert_eq!(edges(&a), 0, "{}", said(&a));
        let taken = format!("> {}", id(&a, 4));
        assert!(a.hud.cmd.transcript().contains(&taken), "{}", said(&a));
        assert!(a.picked_edge_curves.is_empty());
        typed(&mut a, "\u{1b}");
        a.scene.selected.clear();
        typed(&mut a, "Pipe\nChainEdges\nDirection=Forward\n");
        // The edge after the picked one, and no other.
        let m = 4.0 * std::f64::consts::FRAC_1_SQRT_2;
        click(&mut a, [m, 4.0 - m, 3.0]);
        assert_eq!(edges(&a), 2, "{}", said(&a));
    }

    #[test]
    fn sweep2_takes_a_chain_for_either_rail() {
        let mut a = wall();
        typed(&mut a, "Line\n-8,2,3\n-8,0,3\n");
        // The second rail: the same path 2 to the left, as one curve.
        typed(
            &mut a,
            "Line\n-8,2,3\n0,2,3\nArc\n0,4,3\n0,2,3\n2,4,3\nLine\n2,4,3\n2,10,3\n",
        );
        let n: Vec<String> = (7..10).map(|k| id(&a, k)).collect();
        a.scene.selected.clear();
        typed(&mut a, &format!("Join\n{}\n\n", n.join("\n")));
        let (section, rail) = (id(&a, 6), a.scene.doc.objects.last().unwrap().id_string());
        for first in [true, false] {
            let n = a.scene.doc.objects.len();
            a.scene.selected.clear();
            typed(&mut a, "Sweep2\n");
            if !first {
                typed(&mut a, &format!("{rail}\n"));
            }
            typed(&mut a, "ChainEdges\n");
            click(&mut a, [-3.0, 0.0, 3.0]);
            assert_eq!(edges(&a), 3, "{}", said(&a));
            typed(&mut a, "\n");
            if first {
                typed(&mut a, &format!("{rail}\n"));
            }
            typed(&mut a, &format!("{section}\n\n"));
            assert_eq!(a.scene.doc.objects.len(), n + 1, "{first} {}", said(&a));
            // Flat between the rails.
            assert!(off(&a, &[[-4.0, 1.0, 3.0], [3.0, 8.0, 3.0]]) < 1e-3);
            typed(&mut a, "Undo\n");
        }
    }
}
