// SPDX-License-Identifier: GPL-3.0-or-later
//! TextObject (#1751): a line of text as exact curves, planar surfaces or solids, placed on
//! the active CPlane with its baseline starting at the picked point. ONE Undo step.
//!
//! The outlines are the font's own lines and quadratic or cubic Bezier curves
//! (`narwhal_ui_paint_wgpu::outlines`), spaced and kerned by the font; a scale and a move
//! keep them exact. Each outline becomes one closed curve; `Output=Surfaces` makes one planar
//! face per connected part of a letter, with its holes, and `Output=Solids` extrudes that
//! face along the CPlane Z by `Thickness`.
//!
//! * `Font` -- `UbuntuLight`, built in, or the path of a .ttf, .otf or .woff2 file.
//! * `Height` -- the height of a capital letter.
//!
//! OURS: the wording and the first values; fonts are not looked up by the names installed on
//! the system. Font outlines are always closed, so `AllowOpenCurves=Yes` (single-stroke
//! fonts) says "not implemented yet", as do overlapping outlines and variable fonts.
use super::*;
use crate::app::effects_curves::{joined, Made};
use narwhal_pure_core::coords_message::py_format_g;
use narwhal_ui_paint_wgpu::outlines::{outlines, Contour, Outlines, Piece, P2, UBUNTU_LIGHT};
use serde_json::{json, Value};

const NAME: &str = "TextObject";
const BUILT_IN: &str = "UbuntuLight";
const OUTPUTS: [(&str, Output); 3] = [
    ("Curves", Output::Curves),
    ("Surfaces", Output::Surfaces),
    ("Solids", Output::Solids),
];

#[derive(Clone, Copy, Debug, PartialEq)]
enum Output {
    Curves,
    Surfaces,
    Solids,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Session {
    /// The text, once it is typed.
    text: Option<String>,
    /// `Font` was chosen: the next answer is the font.
    asking_font: bool,
    /// A font file, else the built-in font.
    font: Option<std::path::PathBuf>,
    height: f64,
    output: Output,
    thickness: f64,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            text: None,
            asking_font: false,
            font: None,
            height: 1.0,
            output: Output::Curves,
            thickness: 1.0,
        }
    }
}

impl Session {
    pub(super) fn wants_point(&self) -> bool {
        self.text.is_some() && !self.asking_font
    }

    pub(super) fn prompt(&self) -> &'static str {
        match (&self.text, self.asking_font) {
            (None, _) => "Text:",
            (_, true) => "Font file, or UbuntuLight:",
            _ => "Start point:",
        }
    }

    pub(super) fn options(&self) -> Vec<String> {
        if !self.wants_point() {
            return Vec::new();
        }
        let font = self.font.as_deref().and_then(|p| p.file_stem());
        let output = OUTPUTS.iter().find(|(_, o)| *o == self.output);
        vec![
            format!(
                "Font={}",
                font.map_or(BUILT_IN.into(), |f| f.to_string_lossy())
            ),
            format!("Height={}", py_format_g(self.height)),
            format!("Output={}", output.expect("every output is listed").0),
            format!("Thickness={}", py_format_g(self.thickness)),
            "AllowOpenCurves=No".into(),
        ]
    }

    fn read(font: Option<&std::path::Path>, text: &str) -> Result<Outlines, String> {
        match font {
            None => outlines(UBUNTU_LIGHT, text),
            Some(p) => std::fs::read(p)
                .map_err(|e| e.to_string())
                .and_then(|data| outlines(&data, text))
                .map_err(|e| format!("Font {}: {e}", p.display())),
        }
    }

    /// The font typed: the built-in one or a file that has the text.
    fn set_font(&mut self, value: &str) -> Result<(), String> {
        let value = value.trim().trim_matches('"');
        let font = (!value.eq_ignore_ascii_case(BUILT_IN)).then(|| std::path::PathBuf::from(value));
        if font.as_deref().is_some_and(|p| !p.is_file()) {
            return Err(format!(
                "no font file \"{value}\"; fonts by their system name are not implemented yet"
            ));
        }
        Self::read(font.as_deref(), self.text.as_deref().unwrap_or_default())?;
        self.font = font;
        self.asking_font = false;
        Ok(())
    }

    /// One option typed or clicked; an error names what is wrong.
    fn set(&mut self, opt: &str, value: Option<String>) -> Result<(), String> {
        let length = |v: Option<&str>| {
            v.and_then(|v| v.parse::<f64>().ok())
                .filter(|v| v.is_finite() && *v > 0.0)
                .ok_or_else(|| format!("{opt}: type {opt}=<a number above 0>"))
        };
        match (opt, value.as_deref()) {
            ("Font", None) => self.asking_font = true,
            ("Font", Some(v)) => self.set_font(v)?,
            ("Height", v) => self.height = length(v)?,
            ("Thickness", v) => self.thickness = length(v)?,
            ("Output", None) => {
                let at = OUTPUTS.iter().position(|(_, o)| *o == self.output);
                self.output = OUTPUTS[(at.unwrap_or(0) + 1) % OUTPUTS.len()].1;
            }
            ("Output", Some(v)) => {
                let known = OUTPUTS.iter().find(|(n, _)| n.eq_ignore_ascii_case(v));
                self.output = known
                    .ok_or_else(|| format!("Output={v} is not implemented yet"))?
                    .1;
            }
            ("AllowOpenCurves", Some(v)) if yes(Some(v.into()), false) == Some(false) => {}
            ("AllowOpenCurves", _) => {
                return Err("AllowOpenCurves=Yes is not implemented yet".into());
            }
            _ => return Err(format!("{opt} is not implemented yet")),
        }
        Ok(())
    }
}

fn cross2(a: P2, b: P2, c: P2) -> f64 {
    (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
}

/// A contour as a closed polygon, for telling inside from outside only.
fn polygon(c: &Contour) -> Vec<P2> {
    const STEPS: usize = 16;
    let mut out = vec![c.start];
    for p in &c.pieces {
        let a = *out.last().expect("starts with one");
        let mix = |f: &dyn Fn(f64) -> [f64; 4], q: [P2; 4]| {
            (1..STEPS)
                .map(|k| {
                    let w = f(k as f64 / STEPS as f64);
                    [0, 1].map(|i| (0..4).map(|j| w[j] * q[j][i]).sum())
                })
                .collect::<Vec<P2>>()
        };
        match *p {
            Piece::Line(_) => {}
            Piece::Quad(b, e) => out.extend(mix(
                &|t| [(1.0 - t) * (1.0 - t), 2.0 * t * (1.0 - t), t * t, 0.0],
                [a, b, e, e],
            )),
            Piece::Cubic(b, d, e) => out.extend(mix(
                &|t| {
                    let s = 1.0 - t;
                    [s * s * s, 3.0 * s * s * t, 3.0 * s * t * t, t * t * t]
                },
                [a, b, d, e],
            )),
        }
        out.push(p.end());
    }
    out.pop();
    out
}

fn sides(p: &[P2]) -> impl Iterator<Item = (P2, P2)> + '_ {
    (0..p.len()).map(|i| (p[i], p[(i + 1) % p.len()]))
}

/// Twice the signed area.
fn area(p: &[P2]) -> f64 {
    let o = p[0];
    sides(p).map(|(a, b)| cross2(o, a, b)).sum()
}

/// How often the polygon runs around `q`, counterclockwise.
fn winding(p: &[P2], q: P2) -> i32 {
    sides(p)
        .map(|(a, b)| match (a[1] <= q[1], b[1] <= q[1]) {
            (true, false) if cross2(a, b, q) > 0.0 => 1,
            (false, true) if cross2(a, b, q) < 0.0 => -1,
            _ => 0,
        })
        .sum()
}

fn cut_across(p: &[P2], q: &[P2]) -> bool {
    sides(p).any(|(a, b)| {
        sides(q).any(|(c, d)| {
            cross2(a, b, c) * cross2(a, b, d) < 0.0 && cross2(c, d, a) * cross2(c, d, b) < 0.0
        })
    })
}

/// The outer outlines of one glyph, each with its holes, as indices into `contours`. A font
/// fills what an outline runs around (non-zero winding).
fn regions(contours: &[Contour]) -> Result<Vec<(usize, Vec<usize>)>, String> {
    let shapes: Vec<Vec<P2>> = contours.iter().map(polygon).collect();
    for (i, p) in shapes.iter().enumerate() {
        if area(p) == 0.0 {
            return Err("an outline without an area is not implemented yet".into());
        }
        if shapes[i..].iter().any(|q| cut_across(p, q)) {
            return Err("overlapping outlines are not implemented yet".into());
        }
    }
    // What fills just outside and just inside each outline.
    let filled = |i: usize| {
        let p = &shapes[i];
        // The middle of a side: a corner may touch another outline.
        let m = [0, 1].map(|k| (p[0][k] + p[1][k]) / 2.0);
        let around = (0..shapes.len()).filter(|j| *j != i);
        let out: i32 = around.map(|j| winding(&shapes[j], m)).sum();
        (out != 0, out + area(p).signum() as i32 != 0)
    };
    let mut made: Vec<(usize, Vec<usize>)> = (0..shapes.len())
        .filter(|i| filled(*i) == (false, true))
        .map(|i| (i, Vec::new()))
        .collect();
    for i in (0..shapes.len()).filter(|i| filled(*i) == (true, false)) {
        let q = shapes[i][0];
        // The smallest outer outline around the hole.
        let home = made
            .iter_mut()
            .filter(|(o, _)| winding(&shapes[*o], q) != 0)
            .min_by(|a, b| {
                let size = |o: usize| area(&shapes[o]).abs();
                size(a.0).total_cmp(&size(b.0))
            });
        home.ok_or("a hole outside every outline")?.1.push(i);
    }
    Ok(made)
}

/// Where the font's units go: scaled about the start point, in the CPlane.
struct Place {
    frame: [P3; 4],
    height: f64,
    cap: f64,
}

impl Place {
    fn at(&self, p: P2) -> P3 {
        let [o, x, y, _] = self.frame;
        let [u, v] = p.map(|c| c * self.height / self.cap);
        std::array::from_fn(|i| o[i] + x[i] * u + y[i] * v)
    }

    /// The outline's pieces: each run of lines as one polyline, each Bezier curve by itself.
    fn pieces(&self, c: &Contour) -> Vec<NurbsCurve> {
        let mut out = Vec::new();
        let mut run = vec![self.at(c.start)];
        let flush = |run: &mut Vec<P3>, out: &mut Vec<NurbsCurve>| {
            if run.len() > 1 {
                out.push(crate::geom::polyline(run));
            }
        };
        for p in &c.pieces {
            let poles = match *p {
                Piece::Line(e) => {
                    run.push(self.at(e));
                    continue;
                }
                Piece::Quad(a, e) => vec![self.at(a), self.at(e)],
                Piece::Cubic(a, b, e) => vec![self.at(a), self.at(b), self.at(e)],
            };
            flush(&mut run, &mut out);
            let from = *run.last().expect("starts with one");
            let degree = poles.len();
            let end = *poles.last().expect("has an end");
            out.push(NurbsCurve {
                order: degree + 1,
                knots: [vec![0.0; degree], vec![1.0; degree]].concat(),
                cvs: std::iter::once(from)
                    .chain(poles)
                    .flat_map(|p| [p[0], p[1], p[2], 1.0])
                    .collect(),
                rational: false,
            });
            run = vec![end];
        }
        flush(&mut run, &mut out);
        out
    }

    /// The planar face inside `outer` without `holes`, as a recipe.
    fn face(&self, contours: &[Contour], outer: usize, holes: &[usize]) -> Value {
        let loops: Vec<Vec<Value>> = std::iter::once(&outer)
            .chain(holes)
            .map(|k| {
                let edges = self.pieces(&contours[*k]);
                edges.iter().map(crate::app::extrusion_profile).collect()
            })
            .collect();
        json!({"kind": "planar_face", "loops": loops})
    }
}

/// What a run makes.
enum Built {
    Curves(Vec<(Made, Option<hd::Id>)>),
    Solids(Vec<Geometry>),
}

fn build(s: &Session, frame: [P3; 4]) -> Result<Built, String> {
    let text = Session::read(s.font.as_deref(), s.text.as_deref().unwrap_or_default())?;
    if text.glyphs.is_empty() {
        return Err("the text has nothing to draw".into());
    }
    let place = Place {
        frame,
        height: s.height,
        cap: text.cap_height,
    };
    let (mut curves, mut solids) = (Vec::new(), Vec::new());
    for g in &text.glyphs {
        let parts = regions(&g.contours).map_err(|e| format!("\"{}\": {e}", g.text))?;
        for (outer, holes) in parts {
            if s.output == Output::Curves {
                for k in std::iter::once(outer).chain(holes) {
                    curves.push((joined(&place.pieces(&g.contours[k]))?, None));
                }
                continue;
            }
            let face = place.face(&g.contours, outer, &holes);
            let recipe = if s.output == Output::Surfaces {
                face
            } else {
                let dir = frame[3].map(|c| c * s.thickness);
                json!({"kind": "prism", "a": face, "dir": dir, "both": false, "solid": true})
            };
            solids.push(crate::app::exact_solid(NAME, recipe)?);
        }
    }
    Ok(match s.output {
        Output::Curves => Built::Curves(curves),
        _ => Built::Solids(solids),
    })
}

impl App {
    pub(super) fn text_object_option(&mut self, opt: &str, value: Option<String>) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        if let Err(e) = r.text_object.set(opt, value) {
            return self.curve_tool_say(format!("{NAME}: {e}"), false);
        }
        self.ask_curve_tool();
        quiet()
    }

    /// The text, or the font after `Font`; at the start point it is not for this.
    pub(super) fn text_object_input(&mut self, typed: &str) -> Option<Changed> {
        let s = &mut self.crv_tool.as_mut().expect("running").text_object;
        let done = if s.text.is_none() {
            if typed.trim().is_empty() {
                Err("the text is empty; type it, or press Esc to cancel".to_string())
            } else {
                Session::read(None, typed).map(|_| s.text = Some(typed.to_string()))
            }
        } else if s.asking_font {
            if typed.trim().is_empty() {
                // Enter keeps the font.
                s.asking_font = false;
                Ok(())
            } else {
                s.set_font(typed)
            }
        } else if typed.trim().is_empty() {
            Err("pick or type the start point, or press Esc to cancel".into())
        } else {
            return None;
        };
        if let Err(e) = done {
            return Some(self.curve_tool_say(format!("{NAME}: {e}"), false));
        }
        self.ask_curve_tool();
        Some(quiet())
    }

    pub(super) fn text_object_point(&mut self, q: P3) -> Changed {
        let s = self.crv_tool.as_ref().expect("running").text_object.clone();
        let [_, x, y, z] = self.scene.camera().cplane;
        let done = build(&s, [q, x, y, z]).and_then(|b| match b {
            Built::Curves(c) => {
                let n = c.len();
                self.commit_exact_layered(NAME, &[], c)
                    .map(|_| (n, "curve"))
            }
            Built::Solids(g) => {
                let n = g.len();
                let kind = if s.output == Output::Solids {
                    "solid"
                } else {
                    "surface"
                };
                self.add_named(NAME, g, vec![None; n]).map(|_| (n, kind))
            }
        });
        match done {
            Ok((n, kind)) => {
                let many = if n == 1 { "" } else { "s" };
                self.curve_tool_end(format!("{NAME}: added {n} {kind}{many}"), true)
            }
            // The answers stay: another font or output may do.
            Err(e) => self.curve_tool_say(
                format!(
                    "{NAME}: {}; nothing added",
                    e.trim_start_matches("TextObject: ")
                ),
                false,
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};

    const UBUNTU: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/ui_bundle/fonts/Ubuntu-Light.ttf"
    );

    fn undos(a: &App) -> usize {
        a.history
            .authority
            .as_ref()
            .map_or(0, |d| d.doc.undo_count())
    }

    fn said(a: &App, what: &str) -> bool {
        a.hud.cmd.transcript().iter().any(|t| t.contains(what))
    }

    fn curves(a: &App) -> Vec<NurbsCurve> {
        let all = a.scene.doc.objects.iter();
        all.map(|o| match &o.geometry {
            Geometry::Curve(c) => c.clone(),
            g => panic!("{g:?}"),
        })
        .collect()
    }

    fn poles(c: &NurbsCurve) -> Vec<P3> {
        c.cvs
            .chunks_exact(4)
            .map(|p| [p[0] / p[3], p[1] / p[3], p[2] / p[3]])
            .collect()
    }

    /// A square with its corner at (x, y), counterclockwise, or clockwise.
    fn square(x: f64, y: f64, size: f64, ccw: bool) -> Contour {
        let mut p = [[x, y], [x + size, y], [x + size, y + size], [x, y + size]];
        if !ccw {
            p.reverse();
        }
        Contour {
            start: p[0],
            pieces: vec![
                Piece::Line(p[1]),
                Piece::Line(p[2]),
                Piece::Line(p[3]),
                Piece::Line(p[0]),
            ],
        }
    }

    /// Acceptance: "I" of height 10 is one closed curve, exactly 10 high, as one Undo step.
    #[test]
    fn a_capital_i_is_one_closed_curve_of_the_height() {
        assert!(hd::opennurbs_available(), "needs the openNURBS document");
        let mut a = app();
        let before = undos(&a);
        typed(&mut a, "TextObject\n");
        assert_eq!(a.prompt(), "Text:");
        typed(&mut a, "I\nHeight=10\n");
        assert_eq!(
            a.prompt(),
            "Start point ( Font=UbuntuLight  Height=10  Output=Curves  Thickness=1  \
             AllowOpenCurves=No ):"
        );
        typed(&mut a, "3,4,5\n");
        assert!(said(&a, "TextObject: added 1 curve"));
        let c = curves(&a);
        assert_eq!(c.len(), 1);
        let p = poles(&c[0]);
        assert_eq!((c[0].order, p.len()), (2, 5));
        assert_eq!(p[0], p[4], "closed");
        let (lo, hi) = crate::geom::bounds(&a.scene.doc.objects[0].geometry).unwrap();
        assert_eq!((lo[1], hi[1], lo[2], hi[2]), (4.0, 14.0, 5.0, 5.0));
        assert!(
            lo[0] > 3.0 && hi[0] < 7.0,
            "beside the start: {lo:?} {hi:?}"
        );
        assert_eq!(undos(&a), before + 1);
        typed(&mut a, "Undo\n");
        assert!(a.scene.doc.objects.is_empty());
    }

    /// Every curve is the font's own: the degree 2 poles are the font's points, scaled.
    #[test]
    fn letters_keep_their_exact_curves_and_holes() {
        let mut a = app();
        let before = undos(&a);
        typed(&mut a, "TextObject\no b8\nHeight=693\n0,0,0\n");
        // o and b have one hole, 8 has two.
        let made = curves(&a);
        assert_eq!(made.len(), 2 + 2 + 3);
        assert_eq!(undos(&a), before + 1);
        let font = outlines(UBUNTU_LIGHT, "o b8").unwrap();
        for (c, k) in made.iter().zip(&font.glyphs[0].contours) {
            assert_eq!(c.order, 3);
            let want = std::iter::once(k.start).chain(k.pieces.iter().flat_map(|p| match *p {
                Piece::Quad(a, b) => [a, b],
                p => panic!("{p:?}"),
            }));
            let want: Vec<P3> = want.map(|p| [p[0], p[1], 0.0]).collect();
            assert_eq!(poles(c), want);
        }
    }

    #[test]
    fn the_text_stands_in_the_construction_plane() {
        let mut a = app();
        let k = a.scene.active;
        a.scene.views[k].camera.cplane = [[0.; 3], [0., 1., 0.], [0., 0., 1.], [1., 0., 0.]];
        typed(&mut a, "TextObject\nI\nHeight=10\n");
        a.text_object_point([1., 2., 3.]);
        let (lo, hi) = crate::geom::bounds(&a.scene.doc.objects[0].geometry).unwrap();
        assert_eq!((lo[0], hi[0], lo[2], hi[2]), (1.0, 1.0, 3.0, 13.0));
        assert!(lo[1] > 2.0);
    }

    #[test]
    fn wrong_answers_are_named_and_change_nothing() {
        let mut a = app();
        let before = undos(&a);
        let inter = UBUNTU.replace("Ubuntu-Light.ttf", "Inter.woff2");
        typed(&mut a, "TextObject\n");
        for (line, says) in [
            ("", "the text is empty"),
            ("  ", "the text is empty"),
            ("\u{4e2d}", "the font has no \"\u{4e2d}\""),
        ] {
            typed(&mut a, &format!("{line}\n"));
            assert!(said(&a, says), "{line}: {:?}", a.hud.cmd.transcript());
            assert_eq!(a.prompt(), "Text:");
        }
        typed(&mut a, "Height=5\n");
        assert!(a.prompt().contains(" Height=1 "), "that was the text");
        for (line, says) in [
            ("Height=0", "type Height=<a number above 0>"),
            ("Height=-1", "type Height=<a number above 0>"),
            ("Height", "type Height=<a number above 0>"),
            ("Thickness=0", "type Thickness=<a number above 0>"),
            ("Output=Mesh", "Output=Mesh is not implemented yet"),
            (
                "AllowOpenCurves=Yes",
                "AllowOpenCurves=Yes is not implemented yet",
            ),
            (
                "Font=Nowhere",
                "by their system name are not implemented yet",
            ),
            (
                &format!("Font={inter}"),
                "variable fonts are not implemented yet",
            ),
            ("", "pick or type the start point"),
        ] {
            typed(&mut a, &format!("{line}\n"));
            assert!(said(&a, says), "{line}: {:?}", a.hud.cmd.transcript());
            assert!(a
                .prompt()
                .starts_with("Start point ( Font=UbuntuLight  Height=1 "));
        }
        typed(&mut a, "\u{1b}");
        assert!(a.crv_tool.is_none());
        assert_eq!((a.scene.doc.objects.len(), undos(&a)), (0, before));
    }

    #[test]
    fn a_font_file_is_asked_for_and_used() {
        let mut a = app();
        typed(&mut a, "TextObject\nI\nFont\n");
        assert_eq!(a.prompt(), "Font file, or UbuntuLight:");
        typed(&mut a, &format!("{UBUNTU}\n"));
        assert!(a.prompt().contains("Font=Ubuntu-Light "), "{}", a.prompt());
        typed(&mut a, "Font\n\n");
        assert!(a.prompt().contains("Font=Ubuntu-Light "), "Enter keeps it");
        typed(&mut a, "0,0,0\n");
        assert_eq!(curves(&a).len(), 1);
    }

    #[test]
    fn a_click_on_output_takes_the_next() {
        let mut s = Session {
            text: Some("I".into()),
            ..Default::default()
        };
        for want in ["Surfaces", "Solids", "Curves"] {
            s.set("Output", None).unwrap();
            assert_eq!(s.options()[2], format!("Output={want}"));
        }
    }

    #[test]
    fn outlines_are_grouped_as_a_font_fills_them() {
        let ring = [square(0., 0., 9., true), square(1., 1., 7., false)];
        assert_eq!(regions(&ring), Ok(vec![(0, vec![1])]));
        // A part inside the hole with its own hole, and one beside it.
        let more = [
            square(3., 3., 1., false),
            ring[1].clone(),
            square(2., 2., 5., true),
            square(20., 0., 3., true),
            ring[0].clone(),
        ];
        assert_eq!(
            regions(&more),
            Ok(vec![(2, vec![0]), (3, vec![]), (4, vec![1])])
        );
        // Drawn the other way round it fills the same; an outline inside filled stays filled.
        let turned = [square(0., 0., 9., false), square(1., 1., 7., true)];
        assert_eq!(regions(&turned), Ok(vec![(0, vec![1])]));
        let full = [square(0., 0., 9., true), square(1., 1., 7., true)];
        assert_eq!(regions(&full), Ok(vec![(0, vec![])]));
    }

    #[test]
    fn overlapping_and_flat_outlines_are_refused() {
        let over = [square(0., 0., 9., true), square(5., 5., 9., true)];
        assert!(regions(&over).unwrap_err().contains("overlapping"));
        let mut bow = square(0., 0., 9., true);
        // One side crosses another, with an area left.
        bow.pieces[1] = Piece::Line([1., 9.]);
        bow.pieces[2] = Piece::Line([9., 5.]);
        assert!(regions(&[bow]).unwrap_err().contains("overlapping"));
        let flat = Contour {
            start: [0., 0.],
            pieces: vec![Piece::Line([5., 5.]), Piece::Line([0., 0.])],
        };
        assert!(regions(&[flat]).unwrap_err().contains("without an area"));
    }

    #[test]
    fn it_has_a_help_line_and_an_enabled_menu_row() {
        use narwhal_host_chrome::content::MenuRow;
        fn row(rows: &[MenuRow]) -> Option<bool> {
            rows.iter().find_map(|r| match r {
                MenuRow::Item {
                    command: Some(c),
                    enabled,
                    ..
                } if c == "textobject" => Some(*enabled),
                MenuRow::Submenu { rows, .. } => row(rows),
                _ => None,
            })
        }
        assert!(crate::help_lines::help_line(NAME).is_some());
        let mut a = app();
        a.width = 1280;
        a.enable_chrome().unwrap();
        a.resize(1280, 800);
        let menus = a.hud.chrome.as_ref().unwrap().menus().to_vec();
        assert_eq!(menus.iter().find_map(|(_, r)| row(r)), Some(true));
        a.run_chrome_command("textobject");
        assert_eq!(a.prompt(), "Text:");
    }

    #[cfg(not(feature = "exact"))]
    #[test]
    fn solids_need_the_exact_build() {
        let mut a = app();
        typed(&mut a, "TextObject\nI\nOutput=Solids\n0,0,0\n");
        assert!(said(&a, "TextObject: needs the exact (OCCT) build"));
        assert!(a.scene.doc.objects.is_empty());
    }

    /// Acceptance: every solid is a closed solid with planar ends; surfaces have the holes.
    #[cfg(feature = "exact")]
    #[test]
    fn letters_become_closed_solids_or_planar_faces() {
        let inspect = |a: &App| -> Vec<crate::exact::Inspection> {
            let all = a.scene.doc.objects.iter();
            all.map(|o| match &o.geometry {
                Geometry::Solid(crate::exact::Source::Recipe(r)) => {
                    crate::exact::inspect_brep(&crate::exact::replay(r).unwrap()).unwrap()
                }
                g => panic!("{g:?}"),
            })
            .collect()
        };
        let mut a = app();
        let before = undos(&a);
        typed(
            &mut a,
            "TextObject\nIoi8\nHeight=7\nOutput=Solids\nThickness=2\n1,2,3\n",
        );
        // The dot of the i is a solid of its own.
        assert!(
            said(&a, "TextObject: added 5 solids"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(undos(&a), before + 1);
        let i = inspect(&a);
        assert!(i.iter().all(|i| i.valid == 1 && i.airtight == 1), "{i:?}");
        assert!(i.iter().all(|i| i.volume > 0.0), "{i:?}");
        assert_eq!((i[0].face_count, i[0].kinds[0]), (6, 6), "the I is a box");
        let font = outlines(UBUNTU_LIGHT, "I").unwrap();
        let bar = area(&polygon(&font.glyphs[0].contours[0])).abs() / 2.0;
        let want = bar * (7.0 / 693.0) * (7.0 / 693.0) * 2.0;
        assert!((i[0].volume - want).abs() < 1e-9, "{} {want}", i[0].volume);

        let mut a = app();
        typed(&mut a, "TextObject\n8o\nOutput=Surfaces\n0,0,0\n");
        assert!(said(&a, "TextObject: added 2 surfaces"));
        for (o, loops) in a.scene.doc.objects.iter().zip([3, 2]) {
            let Geometry::Solid(crate::exact::Source::Recipe(r)) = &o.geometry else {
                panic!("{o:?}")
            };
            let r: Value = serde_json::from_str(r).unwrap();
            assert_eq!(r["loops"].as_array().unwrap().len(), loops);
        }
        assert!(inspect(&a)
            .iter()
            .all(|i| (i.face_count, i.kinds[0]) == (1, 1)));
    }
}
