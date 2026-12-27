// SPDX-License-Identifier: GPL-3.0-or-later
//! CurvatureGraph / CurvatureGraphOff (#1443), run by the host itself (`shape_cmds`
//! picks the curves). CurvatureGraph adds curves to a persistent curvature display: a
//! comb of hairs along each curve, every hair the curvature vector reversed (pointing
//! away from the centre of curvature) times `Scale`, and the polyline through the hair
//! tips. The curvature is evaluated on the exact NURBS from its first and second
//! derivatives (never from a polyline of it). Each knot span is sampled on its own,
//! its ends evaluated just inside the span, so a curvature jump at a knot shows as a
//! step in the comb. The hairs are display wires only -- never saved, never selectable
//! -- and are re-made from the exact geometry whenever the document changes.
//! CurvatureGraphOff turns the display off.
//!
//! OURS (flagged): command line only (the dialog's colour and U / V controls are not
//! implemented yet); `Scale` is model units per unit of curvature (default 1), and
//! `Density` the hairs per knot span divided by 16 (default 1); surfaces are refused
//! by name ("not implemented yet"); a line shows zero-length hairs.
use super::{App, Changed};
use crate::document::{Geometry, NurbsCurve};
use crate::tess::P3;
use narwhal_host_document as hd;
use narwhal_pure_core::nearest::Nurbs;

/// Hairs per knot span at `Density=1`.
const PER_SPAN: usize = 16;
/// Span ends are evaluated this fraction of the span inside it.
const INSIDE: f64 = 1e-9;
/// The most hairs shown per curve.
const MAX_HAIRS: usize = 20_000;

/// The persistent curvature display.
#[derive(Clone, Debug)]
pub(super) struct CurvGraph {
    pub ids: Vec<hd::Id>,
    pub scale: f64,
    pub density: f64,
    stamp: Option<(u64, Vec<hd::Id>, u64, u64)>,
    pub wires: Vec<Vec<P3>>,
}

impl Default for CurvGraph {
    fn default() -> Self {
        Self {
            ids: Vec::new(),
            scale: 1.0,
            density: 1.0,
            stamp: None,
            wires: Vec::new(),
        }
    }
}

fn quiet() -> Changed {
    Changed {
        redraw: true,
        ..Default::default()
    }
}

#[cfg(test)]
fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// The curvature vector (towards the centre, length 1/radius) from the derivatives:
/// (d1 x d2) x d1 / |d1|^4. Zero where the curve is straight or stationary.
pub(super) fn curvature(d1: P3, d2: P3) -> P3 {
    let l2 = dot(d1, d1);
    if l2.is_nan() || l2 <= 1e-300 {
        return [0.0; 3];
    }
    let k = cross(cross(d1, d2), d1);
    k.map(|v| v / (l2 * l2))
}

/// The comb of `c`: per knot span, its hairs (point, tip) and the tip polyline.
pub(super) fn comb(c: &NurbsCurve, scale: f64, density: f64) -> Vec<Vec<P3>> {
    let mut wires = Vec::new();
    for (hairs, tips) in spans(c, scale, density) {
        wires.extend(hairs);
        wires.push(tips);
    }
    wires
}

/// Per knot span of `c`: its hairs (point, tip) and the tips in order.
pub(super) fn spans(c: &NurbsCurve, scale: f64, density: f64) -> Vec<(Vec<Vec<P3>>, Vec<P3>)> {
    let Some(n) = Nurbs::new(c.order, &c.knots, &c.cvs, c.rational) else {
        return Vec::new();
    };
    let (t0, t1) = n.domain();
    let mut breaks: Vec<f64> = c
        .knots
        .iter()
        .copied()
        .filter(|k| *k > t0 && *k < t1)
        .collect();
    breaks.dedup();
    let mut cuts = vec![t0];
    cuts.extend(breaks);
    cuts.push(t1);
    let per = ((PER_SPAN as f64 * density).round() as usize).clamp(1, MAX_HAIRS);
    let per = per.min(MAX_HAIRS / cuts.len().max(1)).max(1);
    let mut out = Vec::new();
    for w in cuts.windows(2) {
        let (a, b) = (w[0], w[1]);
        let mut tips = Vec::with_capacity(per + 1);
        let mut hairs = Vec::with_capacity(per + 1);
        for i in 0..=per {
            let f = (i as f64 / per as f64).clamp(INSIDE, 1.0 - INSIDE);
            let t = a + (b - a) * f;
            let [p, d1, d2] = n.derivatives(t);
            let k = curvature(d1, d2);
            let tip = [0, 1, 2].map(|j| p[j] - k[j] * scale);
            hairs.push(vec![p, tip]);
            tips.push(tip);
        }
        out.push((hairs, tips));
    }
    out
}

impl App {
    /// CurvatureGraph on `names`: each curve is added to the display, or refused by name.
    pub(super) fn curv_graph_add(&mut self, names: &[String]) -> String {
        let mut added = 0;
        let mut notes = Vec::new();
        for n in names {
            let Some(o) = self.scene.doc.objects.iter().find(|o| &o.id_string() == n) else {
                notes.push(format!("{n}: no longer in the document"));
                continue;
            };
            match &o.geometry {
                Geometry::Curve(_) => {
                    let id = hd::Id(o.id);
                    if !self.curv_graph.ids.contains(&id) {
                        self.curv_graph.ids.push(id);
                        added += 1;
                    }
                }
                Geometry::Brep { .. } | Geometry::Solid(_) => notes.push(format!(
                    "{n}: the surface curvature graph is not implemented yet"
                )),
                _ => notes.push(format!("{n}: not a curve")),
            }
        }
        self.curv_graph.stamp = None;
        let mut msg = format!(
            "CurvatureGraph: showing the curvature of {added} curve{}",
            if added == 1 { "" } else { "s" }
        );
        if !notes.is_empty() {
            msg.push_str(&format!("; {}", notes.join("; ")));
        }
        msg
    }

    /// A typed CurvatureGraph option (`Scale=`, `Density=`); Err is the message.
    pub(super) fn curv_graph_option(&mut self, word: &str) -> Result<(), String> {
        let (name, value) = word.split_once('=').unwrap_or((word, ""));
        let v = value.trim().parse::<f64>();
        match name.trim().to_ascii_lowercase().as_str() {
            "scale" => match v {
                Ok(v) if v.is_finite() && v > 0.0 => self.curv_graph.scale = v,
                _ => return Err("Scale: type a positive number, as Scale=2".into()),
            },
            "density" => match v {
                Ok(v) if v.is_finite() && v > 0.0 && v <= 100.0 => self.curv_graph.density = v,
                _ => return Err("Density: type a number from 0 to 100, as Density=2".into()),
            },
            "color" | "surfaceu" | "surfacev" | "addobjects" | "removeobjects" => {
                return Err(format!("CurvatureGraph: {name} is not implemented yet"))
            }
            _ => return Err(format!("CurvatureGraph: unknown option {word:?}")),
        }
        self.curv_graph.stamp = None;
        Ok(())
    }

    pub(super) fn curv_graph_options(&self) -> String {
        format!(
            "( Scale={}  Density={} )",
            super::measure::fmt_g(self.curv_graph.scale, 6),
            super::measure::fmt_g(self.curv_graph.density, 6)
        )
    }

    /// CurvatureGraphOff: the display is turned off.
    pub(super) fn curv_graph_off(&mut self) -> Changed {
        self.hud.cmd.set_last("CurvatureGraphOff");
        let msg = if self.curv_graph.ids.is_empty() {
            "CurvatureGraphOff: no curvature graph is on".to_string()
        } else {
            let k = self.curv_graph.ids.len();
            // The display is cleared by `sync` (`curv_graph_refresh`).
            self.curv_graph.ids.clear();
            self.curv_graph.stamp = None;
            format!(
                "CurvatureGraphOff: curvature graph off for {k} curve{}",
                if k == 1 { "" } else { "s" }
            )
        };
        self.hud.cmd.message(msg);
        self.sync();
        quiet()
    }

    /// The combs, re-made from the exact curves when the document or options changed.
    pub(super) fn curv_graph_refresh(&mut self) {
        if self.curv_graph.ids.is_empty() {
            self.curv_graph.wires.clear();
            return;
        }
        let revision = self
            .history
            .authority
            .as_ref()
            .map_or(0, |a| a.doc.revision());
        let g = &self.curv_graph;
        let stamp = Some((
            revision,
            g.ids.clone(),
            g.scale.to_bits(),
            g.density.to_bits(),
        ));
        if g.stamp == stamp {
            return;
        }
        let (scale, density) = (g.scale, g.density);
        let mut wires = Vec::new();
        for id in &self.curv_graph.ids {
            if let Some(Geometry::Curve(c)) = self
                .scene
                .doc
                .objects
                .iter()
                .find(|o| o.id == id.0)
                .map(|o| &o.geometry)
            {
                wires.extend(comb(c, scale, density));
            }
        }
        self.curv_graph.wires = wires;
        self.curv_graph.stamp = stamp;
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;

    fn len(w: &[P3]) -> f64 {
        let d = sub(w[1], w[0]);
        dot(d, d).sqrt()
    }
    fn hairs(a: &App) -> Vec<Vec<P3>> {
        a.curv_graph
            .wires
            .iter()
            .filter(|w| w.len() == 2)
            .cloned()
            .collect()
    }

    /// A circle r=2: every hair is 0.5 * Scale long and points AWAY from the centre;
    /// CurvatureGraphOff clears the display; the document never changes.
    #[test]
    fn circle_hairs_are_equal_and_point_outwards() {
        let mut a = app();
        typed(&mut a, "Circle\n1,1,0\n2\n");
        let undos = a.history.authority.as_ref().unwrap().doc.undo_count();
        a.scene.selected = vec![0];
        typed(&mut a, "CurvatureGraph\n");
        assert!(
            a.hud
                .cmd
                .transcript()
                .iter()
                .any(|l| l == "CurvatureGraph: showing the curvature of 1 curve"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let h = hairs(&a);
        assert!(h.len() >= 16, "{}", h.len());
        for w in &h {
            assert!((len(w) - 0.5).abs() < 1e-9, "{}", len(w));
            let r0 = dot(sub(w[0], [1.0, 1.0, 0.0]), sub(w[0], [1.0, 1.0, 0.0])).sqrt();
            let r1 = dot(sub(w[1], [1.0, 1.0, 0.0]), sub(w[1], [1.0, 1.0, 0.0])).sqrt();
            assert!(
                (r0 - 2.0).abs() < 1e-9 && (r1 - 2.5).abs() < 1e-9,
                "outwards: {r0} {r1}"
            );
        }
        // Scale=4: hairs 2 long, re-made at once.
        a.scene.selected.clear();
        let id = a.scene.doc.objects[0].id_string();
        typed(&mut a, &format!("CurvatureGraph\nScale=4\n{id}\n\n"));
        a.sync();
        assert!(hairs(&a).iter().all(|w| (len(w) - 2.0).abs() < 1e-9));
        typed(&mut a, "CurvatureGraphOff\n");
        assert!(a.curv_graph.wires.is_empty() && a.curv_graph.ids.is_empty());
        assert_eq!(
            a.history.authority.as_ref().unwrap().doc.undo_count(),
            undos
        );
    }

    /// A degree-2 curve of three spans: the curvature jumps at its inner knots, so the
    /// two hairs at each knot (one from each span) differ in length.
    #[test]
    fn a_knot_shows_the_curvature_jump() {
        // Clamped degree 2, poles of a zig: spans of very different bending.
        let pts: [P3; 5] = [
            [0., 0., 0.],
            [1., 2., 0.],
            [3., 0., 0.],
            [6., 0.5, 0.],
            [9., 0., 0.],
        ];
        let mut cvs = Vec::new();
        for p in pts {
            cvs.extend([p[0], p[1], p[2], 1.0]);
        }
        let c = NurbsCurve {
            order: 3,
            knots: vec![0., 0., 1., 2., 3., 3.],
            cvs,
            rational: false,
        };
        let w = comb(&c, 1.0, 1.0);
        let hairs: Vec<&Vec<P3>> = w.iter().filter(|w| w.len() == 2).collect();
        assert_eq!(hairs.len(), 3 * (PER_SPAN + 1));
        for k in 1..3 {
            let (end, start) = (hairs[k * (PER_SPAN + 1) - 1], hairs[k * (PER_SPAN + 1)]);
            assert!(
                dot(sub(end[0], start[0]), sub(end[0], start[0])) < 1e-12,
                "same point"
            );
            assert!(
                (len(end) - len(start)).abs() > 1e-3,
                "knot {k}: {} vs {}",
                len(end),
                len(start)
            );
        }
    }

    /// A line has zero-length hairs; a surface is refused by name.
    #[test]
    fn a_line_is_flat_and_surfaces_are_not_implemented() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n5,0,0\nPlane\n0,0,0\n2,2,0\n");
        a.scene.selected = vec![0, 1];
        typed(&mut a, "CurvatureGraph\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(
            t.contains("the surface curvature graph is not implemented yet"),
            "{t}"
        );
        assert!(hairs(&a).iter().all(|w| len(w) < 1e-12));
    }
}
