//! SPDX-License-Identifier: GPL-3.0-or-later
//! SplitKink (#1846) and EqualizeKnots (#1845), on the picked curves.
//!
//! SplitKink: a curve is cut at each of its kinks, an interior knot of full multiplicity
//! where the tangent turns by more than `AngleTolerance`
//! (`narwhal_pure_core::nurbs_kinks::kink_parameters`). The curve runs through a control
//! point of its own there, so every piece is the exact part of the curve: its own
//! control points, weights and knots, nothing refit (`geom::split_at_full_knot`).
//!
//! EqualizeKnots: the knots of a curve become the integers 0, 1, 2, ... (each keeping its
//! multiplicity) ONLY when that is an affine change of parameter, i.e. the distinct knots
//! are already equally spaced. Then the control points are the same and the shape is
//! exactly the same. Unequal spacing cannot be made uniform without changing the shape,
//! so such a curve is refused by name and left as it is.
//!
//! OURS: AngleTolerance defaults to 1 degree (openNURBS' default angle tolerance); the
//! wording; surfaces and other objects are counted and left out; a run that changes
//! nothing records no Undo step.
use super::*;
use narwhal_pure_core::nurbs_kinks::kink_parameters;

/// SplitKink's options, kept for the run.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Session {
    /// Degrees: a turn sharper than this at a full knot is a kink.
    pub angle: f64,
}

impl Default for Session {
    fn default() -> Self {
        Self { angle: 1.0 }
    }
}

impl Session {
    pub fn options(&self) -> Vec<String> {
        vec![format!(
            "AngleTolerance={}",
            narwhal_pure_core::coords_message::py_format_g(self.angle)
        )]
    }

    pub fn set(&mut self, opt: &str, value: Option<String>) -> Result<(), String> {
        if !opt.eq_ignore_ascii_case("AngleTolerance") {
            return Err(format!("SplitKink: unknown option {opt}"));
        }
        let Some(v) = value else {
            return Err("SplitKink: type AngleTolerance=<degrees>".into());
        };
        match v.trim().parse::<f64>() {
            Ok(a) if a.is_finite() && a > 0.0 && a < 180.0 => {
                self.angle = a;
                Ok(())
            }
            _ => Err("SplitKink: AngleTolerance must be above 0 and below 180 degrees".into()),
        }
    }
}

/// The exact pieces of `c` at its kinks sharper than `angle` degrees; `None` when it
/// has none (or cannot be read).
pub(super) fn split_at_kinks(c: &NurbsCurve, angle: f64) -> Option<Vec<NurbsCurve>> {
    let cos = angle.to_radians().cos();
    let ts = kink_parameters(c.order, &c.knots, &c.cvs, cos)?;
    let mut out = Vec::new();
    let mut rest = c.clone();
    for t in ts {
        // A knot above full multiplicity (a gap) is not cut here: the rest keeps it.
        if let Some((l, r)) = crate::geom::split_at_full_knot(&rest, t) {
            out.push(l);
            rest = r;
        }
    }
    if out.is_empty() {
        return None;
    }
    out.push(rest);
    Some(out)
}

/// The knots of `knots` renumbered 0, 1, 2, ... by distinct value, or `Err(())` when the
/// distinct values are not equally spaced (relative 1e-12): then no affine change of
/// parameter makes them uniform.
pub(super) fn equalized(knots: &[f64]) -> Result<Vec<f64>, ()> {
    let mut distinct: Vec<f64> = knots.to_vec();
    distinct.dedup();
    if distinct.len() < 2
        || knots
            .windows(2)
            .any(|w| w[0].partial_cmp(&w[1]).is_none_or(|o| o.is_gt()))
    {
        return Err(());
    }
    let span = distinct[distinct.len() - 1] - distinct[0];
    let d = span / (distinct.len() - 1) as f64;
    let tol = 1e-12 * span.abs().max(1.0);
    if d.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater)
        || distinct.windows(2).any(|w| ((w[1] - w[0]) - d).abs() > tol)
    {
        return Err(());
    }
    let mut out = Vec::with_capacity(knots.len());
    let mut i = 0usize;
    for (j, &k) in knots.iter().enumerate() {
        if j > 0 && k != knots[j - 1] {
            i += 1;
        }
        out.push(i as f64);
    }
    Ok(out)
}

fn skipped_line(n: usize) -> String {
    if n == 1 {
        "skipped 1 object that is not a curve".into()
    } else {
        format!("skipped {n} objects that are not curves")
    }
}

impl App {
    pub(super) fn split_kinks(&mut self, ids: &[hd::Id], angle: f64) -> Changed {
        const NAME: &str = "SplitKink";
        let (mut skipped, mut remove, mut made, mut split) =
            (0, Vec::new(), Vec::new(), Vec::new());
        for &id in ids {
            let Some(Geometry::Curve(c)) = self.geometry_of(id) else {
                skipped += 1;
                continue;
            };
            if let Some(pieces) = split_at_kinks(&c, angle) {
                remove.push(id);
                made.push(pieces.len());
                split.push((id, pieces));
            }
        }
        let mut lines = Vec::new();
        if skipped > 0 {
            lines.push(format!("{NAME}: {}", skipped_line(skipped)));
        }
        if remove.is_empty() {
            lines.push(format!("{NAME}: no kink found; nothing changed"));
            return self.curve_tool_end(lines.join("\n"), false);
        }
        let (n, m) = (remove.len(), made.iter().sum::<usize>());
        // Every piece keeps its curve's attributes (layer, colour, name, user text), as
        // the reference application's split pieces do (OURS: the first piece keeps the
        // curve's id).
        let done = self.replace_curves_with_pieces(NAME, split, false);
        match done {
            Ok(names) => {
                lines.push(format!("{NAME}: split {n} curve(s) into {m} curves"));
                self.scene.selected = self
                    .scene
                    .doc
                    .objects
                    .iter()
                    .enumerate()
                    .filter(|(_, o)| names.contains(&o.id_string()))
                    .map(|(i, _)| i as u32)
                    .collect();
                self.curve_tool_end(lines.join("\n"), true)
            }
            Err(e) => self.curve_tool_end(format!("{NAME}: {e}; nothing changed"), false),
        }
    }

    pub(super) fn equalize_knots(&mut self, ids: &[hd::Id]) -> Changed {
        const NAME: &str = "EqualizeKnots";
        let (mut skipped, mut lines) = (0, Vec::new());
        let (mut names, mut new) = (Vec::new(), std::collections::HashMap::new());
        for &id in ids {
            let Some(Geometry::Curve(c)) = self.geometry_of(id) else {
                skipped += 1;
                continue;
            };
            let label = self.label_of(id);
            match equalized(&c.knots) {
                Ok(k) if k == c.knots => {
                    lines.push(format!("{NAME}: '{label}' already has knots 0, 1, 2, ..."));
                }
                Ok(knots) => {
                    names.push(self.display_name(id).expect("listed"));
                    new.insert(id.0, NurbsCurve { knots, ..c });
                }
                Err(()) => lines.push(format!(
                    "{NAME}: '{label}' has unequal knot spacing; making it uniform would \
                     change its shape, which is not exact; left as it is"
                )),
            }
        }
        if skipped > 0 {
            lines.push(format!("{NAME}: {}", skipped_line(skipped)));
        }
        if new.is_empty() {
            lines.push(format!("{NAME}: nothing changed"));
            return self.curve_tool_end(lines.join("\n"), false);
        }
        let edit = |id: &[u8; 16], g: &mut Geometry| {
            *g = Geometry::Curve(new.get(id).ok_or("the curve is gone")?.clone());
            Ok(())
        };
        let done = self.history.modify_each(&mut self.scene.doc, &names, edit);
        self.scene.rebuild();
        if let Err(e) = done {
            return self.curve_tool_end(format!("{NAME}: {e}; nothing changed"), false);
        }
        lines.push(format!(
            "{NAME}: {} curve(s) now have knots 0, 1, 2, ...; shape unchanged",
            new.len()
        ));
        self.curve_tool_end(lines.join("\n"), true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};

    fn curves(a: &App) -> Vec<NurbsCurve> {
        a.scene
            .doc
            .objects
            .iter()
            .filter_map(|o| match &o.geometry {
                Geometry::Curve(c) => Some(c.clone()),
                _ => None,
            })
            .collect()
    }

    /// A polyline's length from its vertices (each span is an exact line).
    fn length(c: &NurbsCurve) -> f64 {
        assert_eq!(c.order, 2);
        let p: Vec<P3> = c.cvs.chunks_exact(4).map(|h| [h[0], h[1], h[2]]).collect();
        p.windows(2).map(|w| dist(w[0], w[1])).sum()
    }

    fn undo_count(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    fn said(a: &App) -> String {
        a.hud.cmd.transcript().join("\n")
    }

    /// An L polyline is split at its corner into two exact lines whose lengths sum to the
    /// original; one Undo gives the L back.
    #[test]
    fn split_kink_splits_an_l_into_two_exact_pieces_in_one_undo() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        typed(&mut a, "Polyline\n0,0,0\n4,0,0\n4,3,0\n\n");
        let before = curves(&a);
        assert_eq!(before.len(), 1);
        let total = length(&before[0]);
        let steps = undo_count(&a);
        a.scene.selected = vec![0];
        typed(&mut a, "SplitKink\n");
        let after = curves(&a);
        assert_eq!(after.len(), 2, "{}", said(&a));
        assert!((after.iter().map(length).sum::<f64>() - total).abs() < 1e-9);
        let mut lens: Vec<f64> = after.iter().map(length).collect();
        lens.sort_by(f64::total_cmp);
        assert!((lens[0] - 3.0).abs() < 1e-9 && (lens[1] - 4.0).abs() < 1e-9);
        assert_eq!(undo_count(&a), steps + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(curves(&a), before);
    }

    /// Every piece keeps the split curve's layer, colour, name and user text (a piece on
    /// the current layer with default attributes was the defect).
    #[test]
    fn split_kink_pieces_keep_the_curves_attributes() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        a.ensure_authority().unwrap();
        typed(&mut a, "Polyline\n0,0,0\n4,0,0\n4,3,0\n4,3,5\n\n");
        let id = hd::Id(a.scene.doc.objects[0].id);
        let au = a.history.authority.as_mut().unwrap();
        let mut l = au.doc.layers()[0].clone();
        l.name = "Kinked".into();
        l.id = hd::Id::new_random();
        au.step("t", |t| {
            let layer = t.add_layer(l)?;
            t.set_object_layer(id, layer)?;
            t.set_object_color(id, 1, [12, 34, 56, 255])?;
            t.set_object_name(id, "Rail")?;
            t.set_object_user_text(id, "part", Some("A7"))
        })
        .unwrap();
        a.history.refresh_all(&mut a.scene.doc).unwrap();
        a.scene.rebuild();
        let want = a
            .history
            .authority
            .as_ref()
            .unwrap()
            .doc
            .object(id)
            .unwrap()
            .attributes
            .clone();
        let steps = undo_count(&a);
        a.scene.selected = vec![0];
        typed(&mut a, "SplitKink\n");
        assert_eq!(curves(&a).len(), 3, "{}", said(&a));
        assert_eq!(undo_count(&a), steps + 1);
        let d = &a.history.authority.as_ref().unwrap().doc;
        assert_eq!(d.objects().count(), 3);
        for o in d.objects() {
            assert_eq!(o.attributes.layer, want.layer);
            assert_eq!(o.attributes.name, "Rail");
            assert_eq!(o.attributes.color_source, 1);
            assert_eq!(o.attributes.color, want.color);
            assert_eq!(o.attributes.user_strings, want.user_strings);
        }
    }

    /// A smooth curve is unchanged and no Undo step is recorded; a corner below the
    /// AngleTolerance is not a kink.
    #[test]
    fn split_kink_leaves_a_smooth_curve_and_respects_the_angle() {
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n3\n");
        let steps = undo_count(&a);
        a.scene.selected = vec![0];
        typed(&mut a, "SplitKink\n");
        assert_eq!(curves(&a).len(), 1);
        assert_eq!(undo_count(&a), steps);
        assert!(said(&a).contains("SplitKink: no kink found; nothing changed"));
        // A 10 degree corner: no kink at AngleTolerance=20, a kink at the default.
        let mut b = app();
        let (c, s) = (10f64.to_radians().cos(), 10f64.to_radians().sin());
        typed(
            &mut b,
            &format!("Polyline\n0,0,0\n1,0,0\n{},{},0\n\n", 1.0 + c, s),
        );
        let id = b.scene.doc.objects[0].id_string();
        typed(&mut b, &format!("SplitKink\nAngleTolerance=20\n{id}\n"));
        assert_eq!(curves(&b).len(), 1, "{}", said(&b));
        typed(&mut b, &format!("SplitKink\n{id}\n"));
        assert_eq!(curves(&b).len(), 2, "{}", said(&b));
    }

    /// Knots 0, 2, 4 (distinct) become 0, 1, 2 with the same control points, so the
    /// same shape; one Undo step.
    #[test]
    fn equalize_knots_renumbers_equal_spacing_exactly() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        typed(&mut a, "Polyline\n0,0,0\n4,0,0\n4,3,0\n\n");
        let name = [a.scene.doc.objects[0].id_string()];
        let spread = |g: &mut Geometry| {
            let Geometry::Curve(c) = g else { panic!() };
            c.knots = vec![0.0, 2.0, 4.0];
            Ok(())
        };
        a.history.modify(&mut a.scene.doc, &name, spread).unwrap();
        a.scene.rebuild();
        let before = curves(&a)[0].clone();
        let steps = undo_count(&a);
        a.scene.selected = vec![0];
        typed(&mut a, "EqualizeKnots\n");
        let after = curves(&a)[0].clone();
        assert_eq!(after.knots, vec![0.0, 1.0, 2.0], "{}", said(&a));
        assert_eq!(after.cvs, before.cvs);
        assert_eq!(undo_count(&a), steps + 1);
        // Same points at the matching parameters.
        let (p, q) = (nurbs(&before).unwrap(), nurbs(&after).unwrap());
        for i in 0..=20 {
            let s = f64::from(i) / 10.0;
            assert!(dist(p.point(2.0 * s), q.point(s)) < 1e-12);
        }
        typed(&mut a, "Undo\n");
        assert_eq!(curves(&a)[0], before);
    }

    /// Unequal spacing is refused by name, nothing changes and no Undo step is recorded.
    #[test]
    fn equalize_knots_refuses_unequal_spacing() {
        let mut a = app();
        typed(&mut a, "Polyline\n0,0,0\n4,0,0\n4,3,0\n\n");
        let name = [a.scene.doc.objects[0].id_string()];
        let skew = |g: &mut Geometry| {
            let Geometry::Curve(c) = g else { panic!() };
            c.knots = vec![0.0, 1.0, 4.0];
            Ok(())
        };
        a.history.modify(&mut a.scene.doc, &name, skew).unwrap();
        a.scene.rebuild();
        let before = curves(&a)[0].clone();
        let steps = undo_count(&a);
        a.scene.selected = vec![0];
        typed(&mut a, "EqualizeKnots\n");
        assert_eq!(curves(&a)[0], before);
        assert_eq!(undo_count(&a), steps);
        assert!(
            said(&a).contains("has unequal knot spacing"),
            "{}",
            said(&a)
        );
    }

    #[test]
    fn equalized_keeps_multiplicities() {
        assert_eq!(
            equalized(&[0.0, 0.0, 3.0, 6.0, 6.0]),
            Ok(vec![0.0, 0.0, 1.0, 2.0, 2.0])
        );
        assert_eq!(equalized(&[0.0, 0.0, 1.0, 3.0, 3.0]), Err(()));
    }
}
