// SPDX-License-Identifier: GPL-3.0-or-later
//! SimplifyCrv, run by the host itself (NEW in the native host; `shape_cmds` routes its
//! object pick here): each picked curve's spans that are truly lines or circular arcs
//! (within the document tolerance) become exact lines and arcs, collinear and
//! co-circular neighbours combined, every other span kept exactly
//! ([`narwhal_pure_core::simplify_crv`]: nothing is refitted). A curve that becomes
//! several pieces is one exact polycurve. All changed curves are ONE Undo record; a run
//! that changes nothing records none and keeps every curve's identity.
//!
//! OURS (intended, reported): `SubCrv` is not implemented yet; non-curves are skipped
//! and counted; the result stays on the source curve's layer.
use super::App;
use crate::document::{Geometry, NurbsCurve};
use narwhal_host_document as hd;
use narwhal_pure_core::simplify_crv::{simplify, Piece};

fn unit(a: [f64; 3]) -> [f64; 3] {
    let l = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt();
    [a[0] / l, a[1] / l, a[2] / l]
}

/// One simplified piece as its exact NURBS form.
fn piece_curve(p: &Piece) -> Result<NurbsCurve, String> {
    Ok(match p {
        Piece::Line { a, b } => crate::edit::line_curve(*a, *b),
        Piece::Arc {
            start,
            center,
            normal,
            radius,
            closed: true,
            ..
        } => {
            let x = unit([
                start[0] - center[0],
                start[1] - center[1],
                start[2] - center[2],
            ]);
            let y = [
                normal[1] * x[2] - normal[2] * x[1],
                normal[2] * x[0] - normal[0] * x[2],
                normal[0] * x[1] - normal[1] * x[0],
            ];
            crate::geom::circle(*center, *radius, x, y)
        }
        Piece::Arc {
            start, mid, end, ..
        } => crate::geom::arc3(*start, *mid, *end).ok_or("an arc piece is degenerate")?,
        Piece::Span(s) => NurbsCurve {
            order: s.degree + 1,
            knots: s.knots.clone(),
            cvs: s.cvs.clone(),
            rational: s.rational,
        },
    })
}

/// `c` simplified within `tol`: its exact pieces, or `None` when nothing changes.
pub(super) fn simplified(c: &NurbsCurve, tol: f64) -> Result<Option<Vec<NurbsCurve>>, String> {
    match simplify(c.order.saturating_sub(1), &c.knots, &c.cvs, tol) {
        None => Ok(None),
        Some(pieces) => pieces
            .iter()
            .map(piece_curve)
            .collect::<Result<_, _>>()
            .map(Some),
    }
}

impl App {
    /// Simplifies the curves `names` (display names) as ONE Undo record.
    pub(super) fn simplify_curves(&mut self, names: &[String]) -> Result<(String, bool), String> {
        let tol = crate::commands::DOCUMENT_TOLERANCE;
        let mut remove = Vec::new();
        let mut made = Vec::new();
        let mut skipped = 0usize;
        for n in names {
            let Some(o) = self.scene.doc.objects.iter().find(|o| &o.id_string() == n) else {
                continue;
            };
            let Geometry::Curve(c) = &o.geometry else {
                skipped += 1;
                continue;
            };
            let id = o.id;
            if let Some(parts) = simplified(c, tol)? {
                made.push((
                    super::effects_curves::joined(&parts)?,
                    self.layer_id_of(hd::Id(id)),
                ));
                remove.push(n.clone());
            }
        }
        let note = if skipped > 0 {
            format!(" ({skipped} non-curve object(s) skipped)")
        } else {
            String::new()
        };
        if made.is_empty() {
            return Ok((format!("SimplifyCrv: no curve was simplified{note}"), false));
        }
        let k = made.len();
        self.commit_exact_layered("SimplifyCrv", &remove, made)?;
        self.history.refresh(&mut self.scene.doc)?;
        self.scene.rebuild();
        self.scene.selected.clear();
        Ok((
            format!(
                "SimplifyCrv: simplified {k} curve{}{note}",
                if k == 1 { "" } else { "s" }
            ),
            true,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;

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
    fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }
    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    /// A degree-3 curve drawn on a straight line becomes an exact Line (degree 1, two
    /// points), ONE Undo record; Undo restores the cubic.
    #[test]
    fn a_cubic_on_a_line_becomes_a_line() {
        let mut a = app();
        typed(&mut a, "Curve\n0,0,0\n2,0,0\n5,0,0\n9,0,0\n\n");
        let before = curves(&a);
        assert_eq!(before[0].order, 4, "{:?}", a.hud.cmd.transcript());
        a.scene.selected = vec![0];
        let n = undos(&a);
        typed(&mut a, "SimplifyCrv\n");
        assert_eq!(last(&a), "SimplifyCrv: simplified 1 curve");
        let c = &curves(&a)[0];
        assert_eq!((c.order, c.cvs.len()), (2, 8), "{c:?}");
        assert_eq!(undos(&a), n + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(curves(&a), before);
    }

    /// A polyline with a collinear middle vertex loses it; a circle, a real corner and a
    /// freeform curve are left alone (no Undo record, same identity).
    #[test]
    fn collinear_vertices_go_and_exact_or_freeform_curves_stay() {
        let mut a = app();
        typed(&mut a, "Polyline\n0,0,0\n2,0,0\n5,0,0\n\n");
        a.scene.selected = vec![0];
        typed(&mut a, "SimplifyCrv\n");
        let c = &curves(&a)[0];
        assert_eq!(c.cvs.len(), 8, "one line: {c:?}");
        typed(&mut a, "Circle\n0,0,0\n3\n");
        typed(&mut a, "Polyline\n0,0,0\n2,0,0\n2,3,0\n\n");
        typed(&mut a, "Curve\n0,0,0\n1,2,0\n3,-1,0\n4,1,0\n\n");
        let ids: Vec<[u8; 16]> = a.scene.doc.objects.iter().map(|o| o.id).collect();
        let n = undos(&a);
        a.scene.selected = vec![1, 2, 3];
        typed(&mut a, "SimplifyCrv\n");
        assert_eq!(last(&a), "SimplifyCrv: no curve was simplified");
        assert_eq!(undos(&a), n);
        let after: Vec<[u8; 16]> = a.scene.doc.objects.iter().map(|o| o.id).collect();
        assert_eq!(after, ids, "identity kept");
    }

    /// SubCrv is refused by name.
    #[test]
    fn subcrv_is_not_implemented_yet() {
        let mut a = app();
        typed(&mut a, "SimplifyCrv\nSubCrv\n");
        assert!(a
            .hud
            .cmd
            .transcript()
            .iter()
            .any(|l| l == "SimplifyCrv: SubCrv is not implemented yet"));
    }
}
