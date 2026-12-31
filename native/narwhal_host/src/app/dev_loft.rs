//! SPDX-License-Identifier: GPL-3.0-or-later
//! DevLoft (#1720): a developable surface between two open rails
//! (`narwhal_pure_core::dev_loft`), as ONE Undo step. The rails are picked one after the
//! other; the rulings are then shown, and Enter makes the surface.
//!
//! The result is exact where equal shares of both rails belong together (planes, cylinders,
//! cones). Elsewhere the second edge is fitted along the rulings within the document's
//! tolerance, and the command line says how far off it is.
//!
//! OURS: the wording; a second rail that cannot be joined to the first is refused and asked
//! for again.
use super::*;
use crate::app::effects_curves::{nc_of, surface_made};
use crate::document::NurbsSurface;
use narwhal_pure_core::coords_message::py_format_g;
use narwhal_pure_core::dev_loft::{dev_loft, DevLoft, Refusal};

/// Rulings drawn before the surface is made.
const SHOWN: usize = 21;
/// Points along each edge of the preview.
const EDGE: usize = 121;

pub(super) struct Session {
    align: bool,
    rulings: bool,
    /// The surface between the two rails, once both are chosen.
    made: Option<DevLoft>,
    second: Option<hd::Id>,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            align: true,
            rulings: true,
            made: None,
            second: None,
        }
    }
}

impl Session {
    pub(super) fn options(&self) -> Vec<String> {
        [("AutoAlign", self.align), ("Rulings", self.rulings)]
            .map(|(name, on)| format!("{name}={}", if on { "Yes" } else { "No" }))
            .into()
    }

    pub(super) fn ready(&self) -> bool {
        self.made.is_some()
    }

    pub(super) fn prompt(&self, first: bool) -> &'static str {
        match (first, &self.made) {
            (false, _) => "Select the first rail, an open curve:",
            (_, None) => "Select the second rail:",
            _ => "Press Enter to make the surface:",
        }
    }

    pub(super) fn wires(&self) -> Vec<Vec<P3>> {
        let Some(d) = &self.made else {
            return Vec::new();
        };
        let edge = d.rulings(EDGE);
        let mut out: Vec<Vec<P3>> = [0, 1].map(|k| edge.iter().map(|r| r[k]).collect()).into();
        if self.rulings {
            out.extend(d.rulings(SHOWN).into_iter().map(|r| r.to_vec()));
        }
        out
    }
}

fn why(r: Refusal) -> String {
    let rail = |k: usize| ["first", "second"][k];
    match r {
        Refusal::Closed(k) => format!(
            "the {} rail is closed; closed rails are not implemented yet",
            rail(k)
        ),
        Refusal::BadRail(k) => format!("the {} rail is not a curve to work on", rail(k)),
        Refusal::Touch => "the rails meet, which is not implemented yet".into(),
        Refusal::End(k) => format!(
            "no developable surface joins the rails at their {}: their tangents there and the \
             line between them are not in one plane",
            ["start", "end"][k]
        ),
        Refusal::None => {
            "no developable surface runs from one end of the rails to the other".into()
        }
        Refusal::Crossing => {
            "the rulings between the rails would cross; try the other AutoAlign setting".into()
        }
        Refusal::Unreachable => "the second rail could not be followed within the tolerance".into(),
    }
}

impl App {
    /// One or two picked rails.
    pub(super) fn dev_loft_objects(&mut self, ids: &[hd::Id]) -> Changed {
        self.scene.selected.clear();
        for &id in ids {
            let r = self.crv_tool.as_ref().expect("running");
            if r.dev_loft.ready() {
                return self.curve_tool_say("DevLoft: select two curves".into(), false);
            }
            let first = r.first;
            let refused = match self.geometry_of(id) {
                Some(Geometry::Curve(c)) if is_closed(&c) => {
                    Some("is closed; closed rails are not implemented yet")
                }
                Some(Geometry::Curve(_)) if first == Some(id) => Some("is the first rail already"),
                Some(Geometry::Curve(_)) => None,
                _ => Some("is not a curve"),
            };
            if let Some(what) = refused {
                let name = self.label_of(id);
                return self.curve_tool_say(format!("DevLoft: '{name}' {what}"), false);
            }
            let r = self.crv_tool.as_mut().expect("running");
            if first.is_none() {
                r.first = Some(id);
            } else {
                r.dev_loft.second = Some(id);
                if let Err(e) = self.dev_loft_between() {
                    return self
                        .curve_tool_say(format!("DevLoft: {e}. Nothing was created."), false);
                }
            }
        }
        self.ask_curve_tool();
        quiet()
    }

    /// Works the surface out anew. Where there is none the second rail is asked for again.
    fn dev_loft_between(&mut self) -> Result<(), String> {
        let tolerance = self.model_tolerance();
        let r = self.crv_tool.as_ref().expect("running");
        let curve = |id: Option<hd::Id>| match id.and_then(|id| self.geometry_of(id)) {
            Some(Geometry::Curve(c)) => Ok(nc_of(&c)),
            _ => Err("a rail is gone".to_string()),
        };
        let made = curve(r.first).and_then(|a| {
            let b = curve(r.dev_loft.second)?;
            dev_loft(&a, &b, r.dev_loft.align, tolerance).map_err(why)
        });
        let s = &mut self.crv_tool.as_mut().expect("running").dev_loft;
        match made {
            Ok(d) => {
                s.made = Some(d);
                Ok(())
            }
            Err(e) => {
                (s.made, s.second) = (None, None);
                Err(e)
            }
        }
    }

    pub(super) fn dev_loft_option(&mut self, option: &str, value: Option<String>) -> Changed {
        let s = &mut self.crv_tool.as_mut().expect("running").dev_loft;
        let flag = match option {
            "AutoAlign" => &mut s.align,
            _ => &mut s.rulings,
        };
        let Some(on) = yes(value, *flag) else {
            return self.curve_tool_say(format!("DevLoft: {option} must be Yes or No"), false);
        };
        *flag = on;
        if option == "AutoAlign" && s.ready() {
            if let Err(e) = self.dev_loft_between() {
                return self.curve_tool_say(format!("DevLoft: {e}. Nothing was created."), false);
            }
        }
        self.ask_curve_tool();
        quiet()
    }

    /// Enter with both rails chosen.
    pub(super) fn dev_loft_input(&mut self, text: &str) -> Changed {
        if !text.is_empty() {
            return self.curve_tool_say(format!("Unknown answer \"{text}\""), false);
        }
        let s = &mut self.crv_tool.as_mut().expect("running").dev_loft;
        let d = s.made.take().expect("both rails chosen");
        let said = if d.exact {
            "exact".to_string()
        } else {
            format!(
                "{}; the surface turns by at most {} degrees along a ruling",
                approx_deviation(d.deviation),
                py_format_g(d.twist.asin().to_degrees())
            )
        };
        let surface = NurbsSurface {
            order: [d.degree + 1, 2],
            count: [d.cvs.len() / 8, 2],
            knots: [d.knots, vec![0.0, 1.0]],
            cvs: d.cvs,
            rational: d.rational,
        };
        let names = surface_made(surface)
            .and_then(|m| self.commit_exact_layered("DevLoft", &[], vec![(m, None)]));
        match names {
            Ok(names) => self.curve_tool_end(format!("Created {}, {said}", names.join(", ")), true),
            Err(e) => self.curve_tool_end(format!("DevLoft: {e}"), false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};
    use crate::document::Face;

    fn said(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    fn undos(a: &App) -> usize {
        let h = a.history.authority.as_ref();
        h.map_or(0, |h| h.doc.undo_count())
    }

    fn put(a: &mut App, c: NurbsCurve) -> String {
        a.history.add(&mut a.scene.doc, Geometry::Curve(c)).unwrap();
        a.scene.rebuild();
        a.scene.doc.objects.last().unwrap().id_string()
    }

    fn polyline(p: &[P3]) -> NurbsCurve {
        NurbsCurve {
            order: 2,
            knots: (0..p.len()).map(|i| i as f64).collect(),
            cvs: p.iter().flat_map(|p| [p[0], p[1], p[2], 1.0]).collect(),
            rational: false,
        }
    }

    /// A quarter circle about z at `z`, run at another speed when `k` is not 1.
    fn quarter(r: f64, z: f64, k: f64) -> NurbsCurve {
        let (w, e) = (0.5f64.sqrt() * k, k * k);
        let h = [
            [r, 0., z, 1.],
            [r * w, r * w, z * w, w],
            [0., r * e, z * e, e],
        ];
        NurbsCurve {
            order: 3,
            knots: vec![0., 0., 1., 1.],
            cvs: h.concat(),
            rational: true,
        }
    }

    /// Two lines in the plane z = 1 that run opposite ways.
    fn lines(a: &mut App) -> [String; 2] {
        [
            put(a, polyline(&[[0., 0., 1.], [10., 0., 1.]])),
            put(a, polyline(&[[6., 5., 1.], [2., 5., 1.]])),
        ]
    }

    /// The one face of the object at `k`, which openNURBS reads back as valid.
    fn face(a: &App, k: usize) -> Face {
        let o = &a.scene.doc.objects[k];
        let doc = &a.history.authority.as_ref().unwrap().doc;
        let bytes = doc.geometry_archive(hd::Id(o.id)).unwrap();
        assert_eq!(hd::testing::geometry_invalid_reason(&bytes).unwrap(), None);
        match &o.geometry {
            Geometry::Brep { faces, .. } if faces.len() == 1 => faces[0].clone(),
            g => panic!("{g:?}"),
        }
    }

    fn points(f: &Face) -> Vec<P3> {
        (f.surface.cvs.chunks_exact(4))
            .map(|p| [p[0] / p[3], p[1] / p[3], p[2] / p[3]])
            .collect()
    }

    /// Acceptance 1 and 3: two parallel lines, typed, give an exactly flat face in one Undo
    /// step; the rulings are shown before.
    #[test]
    fn dev_loft_of_parallel_lines_is_flat_in_one_undo() {
        let mut a = app();
        let [p, q] = lines(&mut a);
        let before = undos(&a);
        typed(&mut a, "DevLoft\n");
        let options = "( AutoAlign=Yes  Rulings=Yes ):";
        let first = format!("Select the first rail, an open curve {options}");
        assert_eq!(a.prompt(), first);
        typed(&mut a, &format!("{p}\n"));
        assert_eq!(a.prompt(), format!("Select the second rail {options}"));
        assert!(a.curve_tool_wires(None).is_empty());
        typed(&mut a, &format!("{q}\n"));
        assert_eq!(
            a.prompt(),
            format!("Press Enter to make the surface {options}")
        );
        assert_eq!(a.curve_tool_wires(None).len(), 2 + SHOWN);
        typed(&mut a, "Rulings=No\n");
        assert_eq!(a.curve_tool_wires(None).len(), 2);
        assert_eq!((undos(&a), a.scene.doc.objects.len()), (before, 2));
        typed(&mut a, "\n");
        assert!(a.crv_tool.is_none());
        assert!(said(&a).starts_with("Created "), "{}", said(&a));
        assert!(said(&a).ends_with(", exact"), "{}", said(&a));
        let f = face(&a, 2);
        assert_eq!(f.surface.order, [2, 2]);
        let want = [[0., 0., 1.], [2., 5., 1.], [10., 0., 1.], [6., 5., 1.]];
        assert_eq!(points(&f), want);
        assert_eq!(undos(&a), before + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 2);
    }

    #[test]
    fn dev_loft_takes_two_selected_curves() {
        let mut a = app();
        a.history
            .add(&mut a.scene.doc, Geometry::Curve(quarter(5., 0., 1.)))
            .unwrap();
        put(&mut a, quarter(2., 4., 1.));
        a.scene.selected = vec![0, 1];
        typed(&mut a, "DevLoft\n");
        assert!(a.scene.selected.is_empty());
        typed(&mut a, "\n");
        assert!(said(&a).ends_with(", exact"), "{}", said(&a));
        let f = face(&a, 2);
        assert!(f.surface.rational && f.surface.order == [3, 2]);
    }

    /// The second arc runs at another speed: the surface is a fit, and says so.
    #[test]
    fn dev_loft_says_when_the_surface_is_fitted() {
        let mut a = app();
        let p = put(&mut a, quarter(5., 0., 1.));
        let q = put(&mut a, quarter(5., 4., 3.));
        typed(&mut a, &format!("DevLoft\n{p}\n{q}\n\n"));
        let line = said(&a);
        assert!(line.contains(", approximate: largest deviation "), "{line}");
        assert!(line.ends_with(" degrees along a ruling"), "{line}");
        let tolerance = a.model_tolerance();
        for pair in points(&face(&a, 2)).chunks_exact(2).step_by(2) {
            assert!((pair[1][2] - 4.0).abs() <= tolerance, "{pair:?}");
        }
    }

    /// Acceptance 2, and the other refusals; each leaves the document as it was.
    #[test]
    fn dev_loft_refusals_name_the_reason_and_ask_again() {
        let mut a = app();
        let [p, q] = lines(&mut a);
        let ring = put(
            &mut a,
            polyline(&[[0., 0., 5.], [9., 0., 5.], [9., 9., 5.], [0., 0., 5.]]),
        );
        let skew = put(&mut a, polyline(&[[0., 5., 1.], [10., 5., 4.]]));
        let before = (undos(&a), a.scene.doc.objects.len());
        typed(&mut a, &format!("DevLoft\n{ring}\n"));
        assert!(said(&a).ends_with("is closed; closed rails are not implemented yet"));
        assert!(a.prompt().starts_with("Select the first rail"));
        typed(&mut a, &format!("{p}\n{ring}\n"));
        assert!(said(&a).ends_with("is closed; closed rails are not implemented yet"));
        typed(&mut a, &format!("{p}\n"));
        assert!(said(&a).ends_with("is the first rail already"));
        typed(&mut a, &format!("{skew}\n"));
        let line = said(&a);
        assert!(
            line.contains("no developable surface joins the rails at their start"),
            "{line}"
        );
        assert!(line.ends_with("Nothing was created."), "{line}");
        assert!(a.prompt().starts_with("Select the second rail"));
        // The rails run opposite ways, so AutoAlign=No crosses the rulings.
        typed(&mut a, &format!("{q}\nAutoAlign=No\n"));
        assert!(said(&a).contains("the rulings between the rails would cross"));
        assert!(a.prompt().starts_with("Select the second rail"));
        assert!(a.curve_tool_wires(None).is_empty());
        a.key(crate::app::Key::Esc, 0, "");
        assert!(a.crv_tool.is_none());
        assert_eq!((undos(&a), a.scene.doc.objects.len()), before);
    }
}
