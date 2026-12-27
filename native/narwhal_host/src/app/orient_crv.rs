// SPDX-License-Identifier: GPL-3.0-or-later
//! OrientOnCrv (#1458): objects moved (or copied) onto a curve, turned to follow it.
//!
//! The source frame is the active CPlane at the picked base point. The target frame at
//! the curve point nearest the picked new base point has X along the curve tangent
//! (reversed by `Flip`), Z the CPlane Z made perpendicular to that tangent and
//! `Y = Z x X`. The one rigid frame-to-frame matrix goes through the document's exact
//! transform (`xf_apply`: NURBS control points, solid recipes and masters move together,
//! never a display mesh), as ONE Undo record; `Copy=Yes` keeps the originals.
//!
//! OURS (flagged): Copy=No and Flip=No by default; one placement per run (the command
//! ends after it). `OnCurve`, `Perpendicular`, `XFlip`, `YFlip`, `Rotate` and `SubCrv`
//! are not implemented yet and say so; a tangent along the CPlane Z is refused by name.
use super::{quiet, Session, Step};
use crate::app::{App, Changed};
use crate::document::Geometry;
use crate::tess::P3;
use narwhal_host_document as hd;

/// Options listed but not implemented yet (each says so by name).
pub(super) const LATER: [&str; 5] = ["OnCurve", "Perpendicular", "XFlip", "YFlip", "Rotate"];

pub(super) fn options(s: &Session) -> Vec<String> {
    if s.step == Step::Objects {
        return Vec::new();
    }
    let yn = |b: bool| if b { "Yes" } else { "No" };
    let mut v = vec![
        format!("Copy={}", yn(s.copy)),
        format!("Flip={}", yn(s.flip)),
    ];
    v.extend(LATER.iter().map(|o| o.to_string()));
    v.push("SubCrv".into());
    v
}

fn unit(a: P3) -> Option<P3> {
    let l = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt();
    (l > 1e-12).then(|| a.map(|v| v / l))
}

fn cross(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// The frame on the curve at `point` with X along `tangent` (unit) and Z the CPlane `z`
/// made perpendicular to it, or None when the tangent runs along `z`.
pub(super) fn curve_frame(point: P3, tangent: P3, z: P3) -> Option<[P3; 4]> {
    let x = unit(tangent)?;
    let d = z[0] * x[0] + z[1] * x[1] + z[2] * x[2];
    let n = unit([z[0] - d * x[0], z[1] - d * x[1], z[2] - d * x[2]])?;
    Some([point, x, cross(n, x), n])
}

impl App {
    /// The orientation curve chosen.
    pub(super) fn orient_curve(&mut self, id: hd::Id) -> Changed {
        match self.geometry_of(id) {
            Some(Geometry::Curve(c)) if super::super::nurbs(&c).is_some() => {}
            _ => return self.curve_tool_say("OrientOnCrv: pick a curve".into(), false),
        }
        let s = self.xf();
        s.set.retain(|k| *k != id);
        if s.set.is_empty() {
            return self.curve_tool_end(
                "OrientOnCrv: no objects to orient besides the curve; nothing changed".into(),
                false,
            );
        }
        s.path = Some((id, false));
        s.step = Step::OrientTarget;
        self.sync();
        quiet()
    }

    /// The new base point: placed at the curve point nearest `q`.
    pub(super) fn orient_apply(&mut self, q: P3) -> Changed {
        let s = self.xf();
        let (Some((id, _)), Some(base), flip) = (s.path, s.base, s.flip) else {
            return quiet();
        };
        let Some(Geometry::Curve(c)) = self.geometry_of(id) else {
            return self.curve_tool_end("OrientOnCrv: the curve is gone".into(), false);
        };
        let closed = super::super::is_closed(&c);
        let n = super::super::nurbs(&c).expect("checked");
        let t = narwhal_pure_core::nearest::search(&n, q, closed).t;
        let [p, d1, _] = n.derivatives(t);
        let tangent = if flip { d1.map(|v| -v) } else { d1 };
        let [_, x, y, z] = self.scene.camera().cplane;
        let Some(target) = curve_frame(p, tangent, z) else {
            return self.curve_tool_say(
                "OrientOnCrv: the curve runs along the CPlane Z there (Perpendicular is not implemented yet)".into(),
                false,
            );
        };
        let m = super::super::super::shape_cmds::frame_to_frame(&[base, x, y, z], &target);
        self.xf_apply("OrientOnCrv", "Oriented", m)
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::super::tests::{app, typed};
    use super::*;

    fn line(a: &App, name: &str) -> (P3, P3) {
        let o = a
            .scene
            .doc
            .objects
            .iter()
            .find(|o| o.id_string() == name)
            .expect("object");
        match &o.geometry {
            Geometry::Curve(c) => {
                let v = &c.cvs;
                let e = v.len() - 4;
                ([v[0], v[1], v[2]], [v[e], v[e + 1], v[e + 2]])
            }
            g => panic!("not a curve: {g:?}"),
        }
    }

    fn close(a: P3, b: P3) -> bool {
        a.iter().zip(&b).all(|(x, y)| (x - y).abs() < 1e-9)
    }

    fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    #[test]
    fn frame_follows_the_tangent_and_cplane() {
        let f = curve_frame([0.0, 5.0, 0.0], [0.0, 2.0, 0.0], [0.0, 0.0, 1.0]).unwrap();
        assert!(close(f[1], [0.0, 1.0, 0.0]) && close(f[2], [-1.0, 0.0, 0.0]));
        assert!(close(f[3], [0.0, 0.0, 1.0]));
        assert!(curve_frame([0.0; 3], [0.0, 0.0, 3.0], [0.0, 0.0, 1.0]).is_none());
    }

    /// A line along X oriented onto a curve along +Y at y = 5 turns to run along +Y;
    /// Flip turns it to -Y; Copy keeps the original; each run is ONE Undo record.
    #[test]
    fn orient_on_a_line_flip_copy_and_one_undo() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n1,0,0\n");
        typed(&mut a, "Line\n3,0,0\n3,10,0\n");
        let path = a.scene.doc.objects[1].id_string();
        let obj = a.scene.doc.objects[0].id_string();
        let n = undos(&a);
        typed(
            &mut a,
            &format!("OrientOnCrv\n{obj}\n0,0,0\n{path}\n3,5,0\n"),
        );
        let (s, e) = line(&a, &obj);
        assert!(
            close(s, [3.0, 5.0, 0.0]) && close(e, [3.0, 6.0, 0.0]),
            "{s:?} {e:?}"
        );
        assert_eq!(undos(&a), n + 1);
        typed(&mut a, "Undo\n");
        typed(
            &mut a,
            &format!("OrientOnCrv\n{obj}\nFlip=Yes\n0,0,0\n{path}\n3,5,0\n"),
        );
        let (s, e) = line(&a, &obj);
        assert!(
            close(s, [3.0, 5.0, 0.0]) && close(e, [3.0, 4.0, 0.0]),
            "{s:?} {e:?}"
        );
        typed(&mut a, "Undo\n");
        typed(
            &mut a,
            &format!("OrientOnCrv\n{obj}\nCopy=Yes\n0,0,0\n{path}\n3,7,0\n"),
        );
        assert_eq!(a.scene.doc.objects.len(), 3);
        let (s, _) = line(&a, &obj);
        assert!(close(s, [0.0, 0.0, 0.0]), "original kept");
        let copy = a
            .scene
            .doc
            .objects
            .iter()
            .map(|o| o.id_string())
            .find(|n| *n != obj && *n != path)
            .unwrap();
        let (s, e) = line(&a, &copy);
        assert!(
            close(s, [3.0, 7.0, 0.0]) && close(e, [3.0, 8.0, 0.0]),
            "{s:?} {e:?}"
        );
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 2, "one Undo removes the copy");
        typed(&mut a, &format!("OrientOnCrv\n{obj}\nXFlip\n"));
        let t = a.hud.cmd.transcript();
        assert!(
            t.iter().any(|l| l.contains("XFlip is not implemented yet")),
            "{t:?}"
        );
        // The base point is where the object is measured from: base (0,1,0) lands on the
        // curve, so the line ends up one unit to the side of it.
        typed(&mut a, "\n");
        typed(
            &mut a,
            &format!("OrientOnCrv\n{obj}\n0,1,0\n{path}\n3,5,0\n"),
        );
        let (s, e) = line(&a, &obj);
        assert!(
            close(s, [4.0, 5.0, 0.0]) && close(e, [4.0, 6.0, 0.0]),
            "{s:?} {e:?}"
        );
    }

    /// A solid with an exact master moves with it: the exact bounds land on the curve.
    #[cfg(feature = "exact")]
    #[test]
    fn an_exact_solid_follows_its_master() {
        let mut a = app();
        let bytes = crate::exact::replay(r#"{"kind":"box","dx":4,"dy":1,"dz":1}"#).unwrap();
        a.history
            .add(
                &mut a.scene.doc,
                Geometry::Solid(crate::exact::Source::Master(bytes)),
            )
            .unwrap();
        a.scene.rebuild();
        a.sync();
        typed(&mut a, "Line\n10,0,0\n10,20,0\n");
        let solid = a.scene.doc.objects[0].id_string();
        let path = a.scene.doc.objects[1].id_string();
        let id = hd::Id(a.scene.doc.objects[0].id);
        let before = a
            .history
            .authority
            .as_ref()
            .unwrap()
            .doc
            .exact_bounds(id)
            .unwrap();
        typed(
            &mut a,
            &format!("OrientOnCrv\n{solid}\n0,0,0\n{path}\n10,5,0\n"),
        );
        let after = a
            .history
            .authority
            .as_ref()
            .unwrap()
            .doc
            .exact_bounds(id)
            .unwrap();
        // x' = 10 - y, y' = 5 + x: a quarter turn about Z onto the curve.
        let want = [
            10.0 - before[4],
            5.0 + before[0],
            before[2],
            10.0 - before[1],
            5.0 + before[3],
            before[5],
        ];
        for k in 0..6 {
            assert!((after[k] - want[k]).abs() < 1e-6, "{after:?} vs {want:?}");
        }
    }
}
