//! CenterMark (#1428): a centre cross at the exact centre of each picked circle or arc.
//!
//! A child of `curves1`, sharing its running-tool state. The centre, radius and plane
//! come from pure_core's exact `center_mark` on the curve's own NURBS (never from a
//! bounding box or samples); the cross is two exact line segments in the circle's
//! plane, and `Style=MarkAndLines` adds the four centre lines past the circle. All the
//! marks of one run are ONE Undo record. A curve that is not exactly circular is
//! refused by name and nothing changes.
//!
//! OURS (flagged): the marks are plain line curves named `CenterMark<n>` on the
//! current layer (no centre-mark annotation object yet); defaults Size=1, Style=Mark,
//! gap 1/8 of Size and extension 1/4 of Size past the circle (`Style=MarkAndLines`).
//! `Style=None` and `AnnotationStyle` say "not implemented yet".
use super::{App, Changed, Geometry};
use narwhal_host_document as hd;
use narwhal_pure_core::center_mark::{compute_center_mark, AnnotationStyle, CircularInput};

/// CenterMark's options (kept for the session).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Options {
    /// The cross's full width (model units).
    pub(super) size: f64,
    /// `Style=MarkAndLines`: add the centre lines.
    pub(super) lines: bool,
}

impl Default for Options {
    fn default() -> Self {
        // OURS defaults (#1428).
        Self {
            size: 1.0,
            lines: false,
        }
    }
}

impl Options {
    pub(super) fn shown(&self) -> Vec<String> {
        vec![
            format!("Style={}", if self.lines { "MarkAndLines" } else { "Mark" }),
            format!("Size={}", super::num(self.size)),
            "AnnotationStyle".into(),
        ]
    }

    /// Sets option `opt` (the visible name) to `value`.
    pub(super) fn set(&mut self, opt: &str, value: Option<&str>) -> Result<(), String> {
        match opt {
            "Style" => match value.map(str::to_ascii_lowercase).as_deref() {
                Some("mark") => self.lines = false,
                Some("markandlines") => self.lines = true,
                Some("none") => return Err("CenterMark: Style=None is not implemented yet".into()),
                _ => return Err("Style must be Mark or MarkAndLines".into()),
            },
            "Size" => match value.map(str::parse::<f64>) {
                Some(Ok(v)) if v.is_finite() && v > 0.0 => self.size = v,
                _ => return Err("Size: type a positive number".into()),
            },
            other => {
                return Err(format!(
                    "CenterMark: the {other} option is not implemented yet"
                ))
            }
        }
        Ok(())
    }

    fn style(&self) -> AnnotationStyle {
        AnnotationStyle::new(
            "CenterMark",
            self.size,
            self.lines,
            0.25 * self.size,
            0.125 * self.size,
        )
    }
}

impl App {
    /// The picked curves answered: one mark per curve, all in ONE Undo record.
    pub(super) fn center_marks(&mut self, ids: &[hd::Id], opts: Options) -> Changed {
        if ids.is_empty() {
            return self.curve_tool_end(
                "CenterMark: select circles or arcs; nothing changed".into(),
                false,
            );
        }
        let style = opts.style();
        let mut lines = Vec::new();
        for &id in ids {
            let name = self.display_name(id).unwrap_or_default();
            let Some(Geometry::Curve(c)) = self.geometry_of(id) else {
                return self.curve_tool_end(
                    format!("CenterMark: {name} is not a curve; nothing changed"),
                    false,
                );
            };
            let input = CircularInput::NurbsCurve {
                order: c.order,
                knots: &c.knots,
                cvs: &c.cvs,
                rational: c.rational,
            };
            let Ok(mark) = compute_center_mark(input, &style) else {
                return self.curve_tool_end(
                    format!("CenterMark: {name} is not an exact circle or arc; nothing changed"),
                    false,
                );
            };
            for s in mark.cross_segments.iter().chain(&mark.extension_segments) {
                lines.push(Geometry::Curve(crate::edit::line_curve(s.start, s.end)));
            }
        }
        let n = lines.len();
        if let Err(e) = self.add_named("CenterMark", lines, vec![None; n]) {
            return self.curve_tool_end(format!("CenterMark: {e}"), false);
        }
        let k = ids.len();
        let s = if k == 1 { "" } else { "s" };
        self.curve_tool_end(
            format!("CenterMark: added {k} center mark{s} ({n} lines)"),
            true,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::tests::{app, typed};
    use super::*;
    use crate::document::NurbsCurve;

    fn said(a: &App, line: &str) -> bool {
        a.hud.cmd.transcript().iter().any(|l| l.contains(line))
    }

    fn line_ends(a: &App, k: usize) -> ([f64; 3], [f64; 3]) {
        match &a.scene.doc.objects[k].geometry {
            Geometry::Curve(c) => {
                let p = |i: usize| {
                    let w = c.cvs[i * 4 + 3];
                    [c.cvs[i * 4] / w, c.cvs[i * 4 + 1] / w, c.cvs[i * 4 + 2] / w]
                };
                (p(0), p(c.cvs.len() / 4 - 1))
            }
            g => panic!("not a curve: {g:?}"),
        }
    }

    fn mid(e: ([f64; 3], [f64; 3])) -> [f64; 3] {
        [
            (e.0[0] + e.1[0]) / 2.0,
            (e.0[1] + e.1[1]) / 2.0,
            (e.0[2] + e.1[2]) / 2.0,
        ]
    }

    fn len(e: ([f64; 3], [f64; 3])) -> f64 {
        let d = [e.1[0] - e.0[0], e.1[1] - e.0[1], e.1[2] - e.0[2]];
        (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
    }

    /// A circle r=5 at (3,4,0): the cross is centred exactly (1e-12), Size wide, in ONE
    /// Undo record; MarkAndLines reaches past the radius.
    #[test]
    fn center_mark_is_exact_and_one_undo() {
        assert!(hd::opennurbs_available(), "needs the openNURBS document");
        let mut a = app();
        typed(&mut a, "Circle\n3,4,0\n5\n");
        assert_eq!(a.scene.doc.objects.len(), 1, "{:?}", a.hud.cmd.transcript());
        a.scene.selected = vec![0];
        typed(&mut a, "CenterMark\n");
        assert!(
            said(&a, "CenterMark: added 1 center mark (2 lines)"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(a.scene.doc.objects.len(), 3);
        for k in 1..3 {
            let e = line_ends(&a, k);
            let m = mid(e);
            assert!(
                (m[0] - 3.0).abs() < 1e-12 && (m[1] - 4.0).abs() < 1e-12 && m[2].abs() < 1e-12,
                "{m:?}"
            );
            assert!((len(e) - 1.0).abs() < 1e-12, "Size=1");
        }
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 1, "one Undo removes every line");

        a.scene.selected.clear();
        let id = a.scene.doc.objects[0].id_string();
        typed(
            &mut a,
            &format!("CenterMark\nStyle=MarkAndLines\nSize=2\n{id}\n"),
        );
        assert_eq!(a.scene.doc.objects.len(), 7, "{:?}", a.hud.cmd.transcript());
        let reach = (1..7)
            .map(|k| {
                let (p, q) = line_ends(&a, k);
                [p, q]
                    .iter()
                    .map(|p| ((p[0] - 3.0).powi(2) + (p[1] - 4.0).powi(2)).sqrt())
                    .fold(0.0, f64::max)
            })
            .fold(0.0, f64::max);
        assert!(
            (reach - 5.5).abs() < 1e-12,
            "lines end Size/4 past r: {reach}"
        );
    }

    /// A tilted circle: the mark lies in the circle's plane.
    #[test]
    fn center_mark_follows_a_tilted_circle() {
        let mut a = app();
        a.ensure_authority().unwrap();
        // A full circle r=2 about (1,1,1) in the plane x=1 (homogeneous 9-CV form).
        let h = std::f64::consts::FRAC_1_SQRT_2;
        let pts = [
            (1., 0.),
            (1., 1.),
            (0., 1.),
            (-1., 1.),
            (-1., 0.),
            (-1., -1.),
            (0., -1.),
            (1., -1.),
            (1., 0.),
        ];
        let mut cvs = Vec::new();
        for (i, (u, v)) in pts.iter().enumerate() {
            let w = if i % 2 == 1 { h } else { 1.0 };
            cvs.extend([1.0 * w, (1.0 + 2.0 * u) * w, (1.0 + 2.0 * v) * w, w]);
        }
        let c = NurbsCurve {
            order: 3,
            knots: vec![0., 0., 1., 1., 2., 2., 3., 3., 4., 4.],
            cvs,
            rational: true,
        };
        a.history.add(&mut a.scene.doc, Geometry::Curve(c)).unwrap();
        a.scene.rebuild();
        a.scene.selected = vec![0];
        typed(&mut a, "CenterMark\n");
        assert_eq!(a.scene.doc.objects.len(), 3, "{:?}", a.hud.cmd.transcript());
        for k in 1..3 {
            let (p, q) = line_ends(&a, k);
            assert!(
                (p[0] - 1.0).abs() < 1e-12 && (q[0] - 1.0).abs() < 1e-12,
                "in x=1: {p:?} {q:?}"
            );
            let m = mid((p, q));
            assert!(
                (m[1] - 1.0).abs() < 1e-12 && (m[2] - 1.0).abs() < 1e-12,
                "{m:?}"
            );
        }
    }

    /// A line or an ellipse-like curve is refused by name and nothing changes.
    #[test]
    fn center_mark_refuses_non_circles() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n3,0,0\n");
        a.scene.selected = vec![0];
        typed(&mut a, "CenterMark\n");
        assert!(
            said(&a, "is not an exact circle or arc; nothing changed"),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(a.scene.doc.objects.len(), 1);
        assert!(a.crv_tool.is_none());
        a.scene.selected.clear();
        typed(&mut a, "CenterMark\nStyle=None\n");
        assert!(said(&a, "Style=None is not implemented yet"));
    }
}
