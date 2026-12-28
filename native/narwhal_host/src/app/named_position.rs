// SPDX-License-Identifier: GPL-3.0-or-later
//! `NamedPosition`: where chosen objects are, kept under a name in the document, and a
//! way back there by exact rigid motion.
//!
//! An object is described by its defining points (control points, mesh vertices, or
//! those of the exact NURBS form of an OCCT master). Three of them give its placement.
//! Sums over all of them in the frame of those three stay the same under a rigid motion,
//! so an object that was scaled or reshaped since is told apart and left alone.
use super::{docstate::DocPrompt, App, Changed};
use crate::document::{Geometry, NurbsCurve};
use narwhal_host_document as hd;
use narwhal_host_document::states::{NamedPosition, PlacedObject};

type P3 = [f64; 3];

const OPTIONS: [&str; 5] = ["Save", "Restore", "Rename", "Delete", "List"];
const SAVE_PICK: &str = "Select objects to save the position of:";

/// What `NamedPosition` is waiting for.
#[derive(Clone, Debug)]
pub(super) enum Ask {
    Option,
    SaveName(Vec<hd::Id>),
    Replace(Vec<hd::Id>, String),
    Restore,
    Delete,
    RenameFrom,
    RenameTo(String),
}

impl Ask {
    pub(super) fn question(&self) -> String {
        match self {
            Ask::Option => format!("NamedPosition: choose {}", OPTIONS.join(", ")),
            Ask::SaveName(_) => "Name of the position to save:".into(),
            Ask::Replace(_, n) => format!("Position \"{n}\" exists. Replace it? (Yes/No)"),
            Ask::Restore => "Name of the position to restore:".into(),
            Ask::Delete => "Name of the position to delete:".into(),
            Ask::RenameFrom => "Name of the position to rename:".into(),
            Ask::RenameTo(n) => format!("New name for \"{n}\":"),
        }
    }
}

// ---- what an object looks like ------------------------------------------------------

/// The defining points of an object, and the numbers beside them that no motion changes.
#[derive(Default)]
struct Shape {
    points: Vec<P3>,
    numbers: Vec<f64>,
}

impl Shape {
    fn homogeneous(&mut self, cvs: &[f64]) {
        for h in cvs.chunks_exact(4) {
            self.points.push([h[0] / h[3], h[1] / h[3], h[2] / h[3]]);
            self.numbers.push(h[3]);
        }
    }

    fn curve(&mut self, c: &NurbsCurve) {
        self.numbers.push(c.order as f64);
        self.numbers.extend(&c.knots);
        self.homogeneous(&c.cvs);
    }

    fn add(&mut self, g: &Geometry) -> Option<()> {
        match g {
            Geometry::Point(p) => self.points.push(*p),
            Geometry::Curve(c) => self.curve(c),
            Geometry::Brep { faces, edges } => {
                for f in faces {
                    let s = &f.surface;
                    self.numbers.extend(s.order.map(|v| v as f64));
                    self.numbers.extend(s.knots.iter().flatten());
                    self.homogeneous(&s.cvs);
                    for c in f.outer_loop.iter().chain(f.inner_loops.iter().flatten()) {
                        self.curve(c);
                    }
                }
                for c in edges {
                    self.curve(c);
                }
            }
            Geometry::Mesh {
                vertices,
                triangles,
            } => {
                self.points.extend(vertices);
                self.numbers
                    .extend(triangles.iter().flatten().map(|&i| f64::from(i)));
            }
            Geometry::Annotation {
                lines,
                text,
                strokes,
            } => {
                self.points.extend(lines.iter().chain(strokes).flatten());
                self.points.extend(text.iter().map(|t| t.0));
            }
            // A solid is read from its master; an instance from its placement.
            Geometry::Solid(_) | Geometry::Instance(_) => return None,
        }
        Some(())
    }
}

/// `None`: the object has nothing its placement can be read from.
fn shape_of(doc: &hd::Document, id: hd::Id) -> Option<Shape> {
    let o = doc.object(id)?;
    let mut shape = Shape::default();
    if let Some(master) = &o.master {
        let xyz = hd::master_control_points(&master.bintools).ok()?;
        shape.points = xyz.chunks_exact(3).map(|p| [p[0], p[1], p[2]]).collect();
    } else if let Some(instance) = &o.geometry.instance {
        let m = &instance.xform;
        for p in [[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]] {
            shape.points.push(crate::geom::apply(m, p));
        }
        shape.numbers.extend(instance.definition.0.map(f64::from));
    } else {
        shape.add(&crate::authority::display_of(doc, id).ok()??)?;
    }
    (!shape.points.is_empty()).then_some(shape)
}

// ---- placement ----------------------------------------------------------------------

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
fn unit(a: P3) -> Option<P3> {
    let n = dot(a, a).sqrt();
    (n > 0.0).then(|| a.map(|v| v / n))
}

/// Right-handed orthonormal axes of the three points: the first towards the second, the
/// second in their plane. Points on one line get any second axis, points in one place the
/// world axes.
fn axes(p: [P3; 3], size: f64) -> [P3; 3] {
    let flat = 1e-9 * size;
    let u = sub(p[1], p[0]);
    let Some(x) = unit(u).filter(|_| dot(u, u).sqrt() > flat) else {
        return [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    };
    let off = |v: P3| sub(v, x.map(|c| c * dot(v, x)));
    let mut side = off(sub(p[2], p[0]));
    if dot(side, side).sqrt() <= flat {
        let k = (0..3)
            .min_by(|&a, &b| x[a].abs().total_cmp(&x[b].abs()))
            .unwrap_or(0);
        let mut e = [0.0; 3];
        e[k] = 1.0;
        side = off(e);
    }
    let y = unit(side).unwrap_or([0.0, 1.0, 0.0]);
    [x, y, cross(x, y)]
}

/// The first point, the one farthest from it, and the one farthest from their line.
fn anchor(points: &[P3]) -> [usize; 3] {
    let farthest = |f: &dyn Fn(P3) -> f64| {
        (0..points.len())
            .max_by(|&a, &b| f(points[a]).total_cmp(&f(points[b])))
            .unwrap_or(0)
    };
    let a = points[0];
    let i = farthest(&|p| dot(sub(p, a), sub(p, a)));
    let u = sub(points[i], a);
    let j = farthest(&|p| {
        let n = cross(u, sub(p, a));
        dot(n, n)
    });
    [0, i, j]
}

fn size_of(at: [P3; 3]) -> f64 {
    let d = |a: usize, b: usize| dot(sub(at[a], at[b]), sub(at[a], at[b])).sqrt();
    d(0, 1).max(d(0, 2))
}

/// Sums over every point in the frame of the three, with two sets of uneven weights, and
/// over the numbers. A change of one point changes them by at least half as much.
fn sums(shape: &Shape, at: [P3; 3]) -> Vec<f64> {
    let frame = axes(at, size_of(at));
    let weight = |k: usize, row: f64| 0.5 + ((k as f64 + 1.0) * row).fract();
    const ROWS: [f64; 2] = [0.618_033_988_749_895, 0.414_213_562_373_095];
    let mut out = vec![0.0; 8];
    for (k, p) in shape.points.iter().enumerate() {
        let local = frame.map(|axis| dot(sub(*p, at[0]), axis));
        for (r, row) in ROWS.into_iter().enumerate() {
            for (c, v) in local.into_iter().enumerate() {
                out[3 * r + c] += weight(k, row) * v;
            }
        }
    }
    for (k, v) in shape.numbers.iter().enumerate() {
        for (r, row) in ROWS.into_iter().enumerate() {
            out[6 + r] += weight(k, row) * v;
        }
    }
    out
}

fn place_of(id: hd::Id, shape: &Shape) -> PlacedObject {
    let anchor = anchor(&shape.points);
    let at = anchor.map(|k| shape.points[k]);
    PlacedObject {
        id,
        count: shape.points.len(),
        anchor,
        at,
        check: sums(shape, at),
    }
}

/// How far two points that should be one may be apart (file numbers round-trip exactly;
/// the rest is the rounding of repeated motions).
fn tolerance(size: f64, at: [P3; 3]) -> f64 {
    let far = at.iter().flatten().fold(0.0f64, |m, v| m.max(v.abs()));
    1e-8 * size.max(1.0) + 1e-12 * far
}

/// The rigid motion (row-major 4x4, `None`: already there) that takes the object back to
/// `saved`; `Err` when its shape or size is not the saved one.
fn motion(shape: &Shape, saved: &PlacedObject) -> Result<Option<[f64; 16]>, ()> {
    if shape.points.len() != saved.count || saved.anchor.iter().any(|&k| k >= saved.count) {
        return Err(());
    }
    let now = saved.anchor.map(|k| shape.points[k]);
    let (size, tol) = (size_of(saved.at), tolerance(size_of(saved.at), saved.at));
    let check = sums(shape, now);
    if check.len() != saved.check.len()
        || check
            .iter()
            .zip(&saved.check)
            .any(|(a, b)| (a - b).abs() > tol)
    {
        return Err(());
    }
    let (from, to) = (axes(now, size), axes(saved.at, size));
    let mut m = [0.0; 16];
    m[15] = 1.0;
    for r in 0..3 {
        for c in 0..3 {
            m[4 * r + c] = (0..3).map(|k| to[k][r] * from[k][c]).sum();
        }
        m[4 * r + 3] = saved.at[0][r] - (0..3).map(|c| m[4 * r + c] * now[0][c]).sum::<f64>();
    }
    let lands = |a: P3, b: P3| {
        let d = sub(crate::geom::apply(&m, a), b);
        dot(d, d).sqrt() <= tol
    };
    if !(0..3).all(|k| lands(now[k], saved.at[k])) {
        return Err(());
    }
    let still = (0..3).all(|k| {
        let d = sub(now[k], saved.at[k]);
        dot(d, d).sqrt() <= 1e-12 * size.max(1.0)
    });
    Ok((!still).then_some(m))
}

// ---- the command --------------------------------------------------------------------

fn quiet() -> Changed {
    Changed {
        redraw: true,
        ..Default::default()
    }
}

fn positions(a: &App) -> Vec<NamedPosition> {
    a.history
        .authority
        .as_ref()
        .map_or_else(Vec::new, |a| a.doc.named_positions())
}

impl App {
    /// `NamedPosition [option [name]]`.
    pub(super) fn position_command(&mut self, rest: &str) -> Changed {
        self.hud.cmd.set_last("NamedPosition");
        let (option, name) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
        if option.is_empty() {
            return self.position_ask(Ask::Option);
        }
        let c = self.position_input(Ask::Option, option);
        match self.doc_prompt.take() {
            Some(DocPrompt::Positions(ask)) if !name.trim().is_empty() => {
                self.position_input(ask, name.trim())
            }
            other => {
                self.doc_prompt = other;
                c
            }
        }
    }

    fn position_ask(&mut self, ask: Ask) -> Changed {
        self.doc_prompt = Some(DocPrompt::Positions(ask));
        self.ask_states();
        quiet()
    }

    fn position_say(&mut self, message: impl Into<String>) -> Changed {
        self.hud.cmd.message(message.into());
        self.sync();
        quiet()
    }

    pub(super) fn position_input(&mut self, ask: Ask, line: &str) -> Changed {
        let line = line.trim();
        if line.is_empty() {
            return match ask {
                Ask::Option => self.position_say("NamedPosition cancelled"),
                _ => self.position_say("NamedPosition: refused: a position needs a name"),
            };
        }
        let list = positions(self);
        let known = |name: &str| list.iter().any(|p| p.name == name);
        let unknown = |name: &str| format!("NamedPosition: no named position \"{name}\"");
        match ask {
            Ask::Option => self.position_option(line),
            Ask::SaveName(ids) if known(line) => {
                self.position_ask(Ask::Replace(ids, line.to_owned()))
            }
            Ask::SaveName(ids) => self.save_position(&ids, line),
            Ask::Replace(ids, name) => {
                if ["yes", "y"].iter().any(|w| line.eq_ignore_ascii_case(w)) {
                    self.save_position(&ids, &name)
                } else if ["no", "n"].iter().any(|w| line.eq_ignore_ascii_case(w)) {
                    self.position_say(format!("NamedPosition: \"{name}\" kept as it was"))
                } else {
                    self.position_ask(Ask::Replace(ids, name))
                }
            }
            Ask::Restore | Ask::Delete | Ask::RenameFrom if !known(line) => {
                self.position_say(unknown(line))
            }
            Ask::Restore => self.restore_position(line),
            Ask::Delete => {
                let mut list = list;
                list.retain(|p| p.name != line);
                self.store_positions(&list, format!("Deleted position \"{line}\""))
            }
            Ask::RenameFrom => self.position_ask(Ask::RenameTo(line.to_owned())),
            Ask::RenameTo(old) => {
                if known(line) {
                    return self.position_say(format!(
                        "NamedPosition: refused: a position \"{line}\" exists"
                    ));
                }
                if !known(&old) {
                    return self.position_say(unknown(&old));
                }
                let mut list = list;
                for p in list.iter_mut().filter(|p| p.name == old) {
                    p.name = line.to_owned();
                }
                self.store_positions(&list, format!("Renamed position \"{old}\" to \"{line}\""))
            }
        }
    }

    fn position_option(&mut self, line: &str) -> Changed {
        let Some(option) = OPTIONS.iter().find(|o| o.eq_ignore_ascii_case(line)) else {
            self.hud.cmd.message(format!("Unknown option \"{line}\""));
            return self.position_ask(Ask::Option);
        };
        match *option {
            "Save" => {
                let ids = self.selected_ids();
                if ids.is_empty() {
                    self.pick_for = Some(("NamedPosition Save".into(), SAVE_PICK));
                    self.sync();
                    return quiet();
                }
                self.position_ask(Ask::SaveName(ids))
            }
            "Restore" => self.position_ask(Ask::Restore),
            "Rename" => self.position_ask(Ask::RenameFrom),
            "Delete" => self.position_ask(Ask::Delete),
            _ => {
                let list = positions(self);
                if list.is_empty() {
                    return self.position_say("No named positions");
                }
                for p in list {
                    let n = p.objects.len();
                    self.hud.cmd.message(format!("{} ({n} object(s))", p.name));
                }
                self.sync();
                quiet()
            }
        }
    }

    /// `list` as the document's named positions, one Undo step.
    fn store_positions(&mut self, list: &[NamedPosition], said: String) -> Changed {
        let Some(a) = self.history.authority.as_mut() else {
            return self.position_say("no document");
        };
        let done = a.step("NamedPosition", |t| t.set_named_positions(list));
        self.keep_selection_after_edit(
            done.map(|()| said)
                .map_err(|e| format!("NamedPosition: {e}")),
        )
    }

    fn save_position(&mut self, ids: &[hd::Id], name: &str) -> Changed {
        let Some(a) = self.history.authority.as_ref() else {
            return self.position_say("no document");
        };
        let objects: Vec<PlacedObject> = ids
            .iter()
            .filter_map(|&id| shape_of(&a.doc, id).map(|s| place_of(id, &s)))
            .collect();
        let left = ids.len() - objects.len();
        if objects.is_empty() {
            return self
                .position_say("NamedPosition: refused: no object here has a position to save");
        }
        let mut said = format!("Saved position \"{name}\" ({} object(s))", objects.len());
        if left > 0 {
            said += &format!("; {left} with no position to save skipped");
        }
        let mut list = a.doc.named_positions();
        let new = NamedPosition {
            name: name.to_owned(),
            objects,
        };
        match list.iter_mut().find(|p| p.name == name) {
            Some(p) => *p = new,
            None => list.push(new),
        }
        self.store_positions(&list, said)
    }

    fn restore_position(&mut self, name: &str) -> Changed {
        let Some(a) = self.history.authority.as_mut() else {
            return self.position_say("no document");
        };
        let Some(position) = a.doc.named_positions().into_iter().find(|p| p.name == name) else {
            return self.position_say(format!("NamedPosition: no named position \"{name}\""));
        };
        let (mut deleted, mut locked, mut changed, mut there) = (0, 0, 0, 0);
        let mut moves = Vec::new();
        for saved in &position.objects {
            let Some(o) = a.doc.object(saved.id) else {
                deleted += 1;
                continue;
            };
            if o.attributes.mode == hd::MODE_LOCKED
                || crate::authority::layer_locked(&a.doc, o.attributes.layer)
            {
                locked += 1;
                continue;
            }
            match shape_of(&a.doc, saved.id)
                .ok_or(())
                .and_then(|s| motion(&s, saved))
            {
                Ok(Some(m)) => moves.push((saved.id, m)),
                Ok(None) => there += 1,
                Err(()) => changed += 1,
            }
        }
        let done = a.step("NamedPosition", |t| {
            for (id, m) in &moves {
                let o = t.document().transformed_object(*id, m)?;
                t.replace_object(o)?;
            }
            Ok(())
        });
        let mut said = format!("Restored position \"{name}\": {} moved", moves.len());
        for (n, what) in [
            (there, "already there"),
            (deleted, "deleted, skipped"),
            (locked, "locked, skipped"),
            (changed, "scaled or reshaped since saving, skipped"),
        ] {
            if n > 0 {
                said += &format!(", {n} {what}");
            }
        }
        self.keep_selection_after_edit(
            done.map(|()| said)
                .map_err(|e| format!("NamedPosition: {e}")),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, last, typed};
    use super::*;
    use narwhal_ui_core::routing::Key;

    fn doc(a: &App) -> &hd::Document {
        &a.history.authority.as_ref().unwrap().doc
    }

    fn ids(a: &App) -> Vec<hd::Id> {
        doc(a).object_ids().to_vec()
    }

    fn points(a: &App, id: hd::Id) -> Vec<P3> {
        shape_of(doc(a), id).expect("a shape").points
    }

    fn same(a: &[P3], b: &[P3]) -> bool {
        a.len() == b.len()
            && a.iter()
                .zip(b)
                .all(|(p, q)| (0..3).all(|i| (p[i] - q[i]).abs() < 1e-9))
    }

    fn select(a: &mut App, chosen: &[hd::Id]) {
        a.scene.selected = (0..a.scene.doc.objects.len() as u32)
            .filter(|&k| {
                chosen
                    .iter()
                    .any(|i| i.0 == a.scene.doc.objects[k as usize].id)
            })
            .collect();
        a.sync();
    }

    #[cfg(feature = "exact")]
    fn face_types(a: &App, id: hd::Id) -> String {
        let m = doc(a)
            .object(id)
            .unwrap()
            .master
            .as_ref()
            .expect("a master");
        m.summary["face_types"].to_string()
    }

    /// A box and a cylinder are saved, moved and turned in space, and restored: every
    /// control point is back within 1e-9, the face types are the same, one Undo returns to
    /// the moved state; after a save and reload of the file Restore still works.
    #[test]
    #[cfg(feature = "exact")]
    fn solids_come_back_after_move_rotate_and_reload() {
        if !hd::opennurbs_available() {
            return;
        }
        let mut a = app();
        typed(&mut a, "Box\n0,0,0\n3,2,0\n4\n");
        typed(&mut a, "Cylinder\n9,4,0\n2\n3\n");
        let made = ids(&a);
        assert_eq!(made.len(), 2);
        let saved: Vec<_> = made.iter().map(|&i| points(&a, i)).collect();
        let faces: Vec<_> = made.iter().map(|&i| face_types(&a, i)).collect();
        select(&mut a, &made);
        typed(&mut a, "NamedPosition Save Start here\n");
        assert!(last(&a).contains("(2 object(s))"), "{}", last(&a));

        let move_and_turn = |a: &mut App| {
            select(a, &made);
            typed(a, "Move\n0,0,0\n5,-7,2\n");
            select(a, &made);
            typed(a, "Rotate\n1,1,0\n37\n");
            select(a, &made);
            typed(a, "Rotate3D\n0,0,0\n1,2,3\n71\n");
        };
        // Each recipe's placement.
        let placed = |a: &App, id: hd::Id| -> Vec<f64> {
            let recipe = doc(a).object(id).unwrap().geometry.recipe();
            let v: serde_json::Value = serde_json::from_str(recipe.expect("a recipe")).unwrap();
            let x = v["xform"].as_array().unwrap();
            x.iter().map(|n| n.as_f64().unwrap()).collect()
        };
        let recipes: Vec<_> = made.iter().map(|&i| placed(&a, i)).collect();
        move_and_turn(&mut a);
        let moved: Vec<_> = made.iter().map(|&i| points(&a, i)).collect();
        assert!(!same(&moved[0], &saved[0]) && !same(&moved[1], &saved[1]));
        assert!(placed(&a, made[0])[10] < 0.9, "turned out of the plane");

        typed(&mut a, "NamedPosition Restore Start here\n");
        assert!(last(&a).contains("2 moved"), "{}", last(&a));
        for k in 0..2 {
            assert!(same(&points(&a, made[k]), &saved[k]), "object {k}");
            assert_eq!(face_types(&a, made[k]), faces[k]);
            let o = doc(&a).object(made[k]).unwrap();
            assert!(o.master.is_some());
        }
        // The recipes followed.
        for k in 0..2 {
            let now = placed(&a, made[k]);
            assert!(
                now.iter()
                    .zip(&recipes[k])
                    .all(|(p, q)| (p - q).abs() < 1e-9),
                "{now:?}"
            );
        }
        typed(&mut a, "Undo\n");
        for k in 0..2 {
            assert!(same(&points(&a, made[k]), &moved[k]), "undo {k}");
        }
        typed(&mut a, "NamedPosition Restore Start here\n");

        let folder = std::env::temp_dir().join(format!("nw-namedposition-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("p.3dm");
        a.history
            .authority
            .as_mut()
            .unwrap()
            .doc
            .save_3dm(&file)
            .unwrap();
        let mut read = hd::Document::open_3dm(&file).unwrap();
        std::fs::remove_dir_all(&folder).ok();
        read.assign_app_names();
        read.adopt_exact_masters();
        let mut b = app();
        let shown = crate::authority::display_cache(&read).unwrap();
        b.history =
            crate::edit::History::with_authority(crate::authority::Authority::from_document(read));
        b.scene.replace_document(shown);
        b.sync();
        move_and_turn(&mut b);
        typed(&mut b, "NamedPosition Restore Start here\n");
        assert!(last(&b).contains("2 moved"), "{}", last(&b));
        for k in 0..2 {
            assert!(same(&points(&b, made[k]), &saved[k]), "reloaded {k}");
            assert_eq!(face_types(&b, made[k]), faces[k]);
        }
    }

    /// Curves and points come back too; a scaled, a deleted and a locked object are each
    /// left alone and counted.
    #[test]
    fn scaled_deleted_and_locked_objects_are_skipped() {
        if !hd::opennurbs_available() {
            return;
        }
        let mut a = app();
        for line in [
            "Line\n0,0,0\n4,0,0\n",
            "Circle\n8,0,0\n2\n",
            "Point\n1,2,3\n",
            "Line\n0,5,0\n4,5,0\n",
            "Line\n0,7,0\n4,7,0\n",
        ] {
            typed(&mut a, line);
        }
        let made = ids(&a);
        let saved: Vec<_> = made.iter().map(|&i| points(&a, i)).collect();
        select(&mut a, &made);
        typed(&mut a, "NamedPosition Save A\n");
        select(&mut a, &made);
        typed(&mut a, "Move\n0,0,0\n1,2,3\n");
        select(&mut a, &made[1..2]);
        typed(&mut a, "Scale\n0,0,0\n2\n");
        select(&mut a, &made[3..4]);
        typed(&mut a, "Delete\n");
        select(&mut a, &made[4..5]);
        typed(&mut a, "Lock\n");
        let (circle, locked) = (points(&a, made[1]), points(&a, made[4]));
        typed(&mut a, "NamedPosition Restore A\n");
        let said = last(&a);
        for part in [
            "2 moved",
            "1 deleted, skipped",
            "1 locked, skipped",
            "1 scaled or reshaped since saving, skipped",
        ] {
            assert!(said.contains(part), "{said}");
        }
        assert!(same(&points(&a, made[0]), &saved[0]));
        assert!(same(&points(&a, made[2]), &saved[2]));
        assert_eq!(points(&a, made[1]), circle);
        assert_eq!(points(&a, made[4]), locked);
        // Nothing to move: said so, and no Undo step is made.
        let revision = doc(&a).revision();
        typed(&mut a, "NamedPosition Restore A\n");
        assert!(
            last(&a).contains("0 moved, 2 already there"),
            "{}",
            last(&a)
        );
        assert_eq!(doc(&a).revision(), revision);
    }

    /// Meshes and surfaces come back after a turn too.
    #[test]
    fn meshes_and_surfaces_come_back() {
        if !hd::opennurbs_available() {
            return;
        }
        let mut a = app();
        typed(&mut a, "MeshBox\n0,0,0\n3,2,0\n4\n2\n3\n4\n");
        typed(&mut a, "SrfPt\n5,0,0\n9,0,0\n9,3,1\n5,3,0\n");
        let made = ids(&a);
        assert_eq!(made.len(), 2, "{:?}", a.hud.cmd.transcript());
        let saved: Vec<_> = made.iter().map(|&i| points(&a, i)).collect();
        select(&mut a, &made);
        typed(&mut a, "NamedPosition Save A\n");
        select(&mut a, &made);
        typed(&mut a, "Rotate\n1,1,0\n123\n");
        typed(&mut a, "NamedPosition Restore A\n");
        assert!(last(&a).contains("2 moved"), "{}", last(&a));
        for k in 0..2 {
            assert!(same(&points(&a, made[k]), &saved[k]), "object {k}");
        }
    }

    /// The command asks: with nothing selected for the objects first; an existing name is
    /// replaced only on Yes; Rename, Delete and List; unknown and empty names are refused;
    /// Save, Rename and Delete are one Undo step each.
    #[test]
    fn the_command_asks_and_renames_and_deletes() {
        if !hd::opennurbs_available() {
            return;
        }
        let mut a = app();
        typed(&mut a, "Point\n1,2,3\n");
        let point = ids(&a)[0];
        a.scene.selected.clear();
        a.sync();
        let names = |a: &App| -> Vec<String> {
            doc(a)
                .named_positions()
                .into_iter()
                .map(|p| p.name)
                .collect()
        };
        typed(&mut a, "NamedPosition\nSave\n");
        assert_eq!(a.pick_for_prompt().as_deref(), Some(SAVE_PICK));
        select(&mut a, &[point]);
        typed(&mut a, "\n");
        typed(&mut a, "One\n");
        assert_eq!(names(&a), ["One"]);
        let first = doc(&a).named_positions();

        select(&mut a, &[point]);
        typed(&mut a, "Move\n0,0,0\n1,0,0\n");
        select(&mut a, &[point]);
        typed(&mut a, "NamedPosition Save One\n");
        assert!(a.hud.cmd.transcript().join("\n").contains("Replace it?"));
        typed(&mut a, "No\n");
        assert_eq!(doc(&a).named_positions(), first);
        select(&mut a, &[point]);
        typed(&mut a, "NamedPosition Save One\nYes\n");
        assert_ne!(doc(&a).named_positions(), first);
        typed(&mut a, "Undo\n");
        assert_eq!(doc(&a).named_positions(), first);

        typed(&mut a, "NamedPosition\nRename\nOne\nTwo\n");
        assert_eq!(names(&a), ["Two"]);
        typed(&mut a, "NamedPosition List\n");
        assert!(last(&a).contains("Two (1 object(s))"), "{}", last(&a));
        for option in ["Restore", "Delete", "Rename"] {
            typed(&mut a, &format!("NamedPosition {option} One\n"));
            assert!(
                last(&a).contains("no named position \"One\""),
                "{}",
                last(&a)
            );
        }
        typed(&mut a, "NamedPosition Delete\n\n");
        assert!(last(&a).contains("needs a name"), "{}", last(&a));
        assert_eq!(names(&a), ["Two"]);
        typed(&mut a, "NamedPosition Delete Two\n");
        assert!(names(&a).is_empty());
        typed(&mut a, "Undo\n");
        assert_eq!(names(&a), ["Two"]);
        typed(&mut a, "Undo\n");
        assert_eq!(names(&a), ["One"]);

        typed(&mut a, "NamedPosition\n");
        a.key(Key::Esc, 0, "");
        assert!(a.doc_prompt.is_none());
    }

    /// The motion found is the rigid one for points in space and on a line, and none for a
    /// shape of another size or with one point elsewhere.
    #[test]
    fn only_a_rigid_motion_is_found() {
        let shape = |points: &[P3]| Shape {
            points: points.to_vec(),
            numbers: vec![1.0, 2.0],
        };
        let cloud = [
            [0.0, 0.0, 0.0],
            [3.0, 0.0, 0.0],
            [0.0, 2.0, 0.0],
            [1.0, 1.0, 5.0],
        ];
        let line = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [4.0, 0.0, 0.0]];
        let turn = |p: P3| [-p[1] + 7.0, p[0] - 1.0, p[2] + 2.0];
        for set in [&cloud[..], &line[..], &cloud[..1]] {
            let saved = place_of(hd::Id::NIL, &shape(set));
            assert_eq!(motion(&shape(set), &saved), Ok(None));
            let now: Vec<P3> = set.iter().map(|&p| turn(p)).collect();
            let m = motion(&shape(&now), &saved).unwrap().expect("moved");
            let back: Vec<P3> = now.iter().map(|&p| crate::geom::apply(&m, p)).collect();
            assert!(same(&back, set), "{back:?}");
        }
        let saved = place_of(hd::Id::NIL, &shape(&cloud));
        let scaled: Vec<P3> = cloud.iter().map(|p| p.map(|v| v * 1.001)).collect();
        assert_eq!(motion(&shape(&scaled), &saved), Err(()));
        // A mirror image has the same distances.
        let mirrored: Vec<P3> = cloud.iter().map(|p| [p[0], p[1], -p[2]]).collect();
        assert_eq!(motion(&shape(&mirrored), &saved), Err(()));
        // A point that is none of the three.
        for k in 0..cloud.len() {
            let mut bent = cloud;
            bent[k][1] += 1e-3;
            assert_eq!(motion(&shape(&bent), &saved), Err(()), "point {k}");
        }
        let mut reweighted = shape(&cloud);
        reweighted.numbers[1] = 2.5;
        assert_eq!(motion(&reweighted, &saved), Err(()));
    }
}
