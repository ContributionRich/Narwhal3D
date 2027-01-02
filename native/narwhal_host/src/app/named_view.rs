// SPDX-License-Identifier: GPL-3.0-or-later
//! `-NamedView` on the command line: Save, Restore, Delete, Rename and List on the
//! document's named-view table (saved with the file).
//!
//! * Save -- `Name of view to save:`; the active viewport's camera (eye, direction, up,
//!   frustum, target) as `Scene::document_views` writes it. ONE Undo step.
//! * Restore -- `Name of view to restore:`; the active viewport takes the saved eye,
//!   direction, up, target and projection. A view change, not a document edit (no Undo
//!   step). OURS: the viewport's lens and CPlane are kept.
//! * Delete -- `Name of view to delete:`. ONE Undo step.
//! * Rename -- `Name of view to rename:` then `New name:`. ONE Undo step.
//! * List -- the saved names. Enter at the option prompt ends the command.
//!
//! OURS: prompt wording, messages, and refusing a duplicate name (the document table
//! requires unique names).
use super::App;
use narwhal_command_core::text::repr;
use narwhal_host_document::NamedView;

pub(super) const OPTIONS: [&str; 5] = ["Save", "Restore", "Delete", "Rename", "List"];

pub(super) fn prompt(option: Option<&str>, old: Option<&str>) -> String {
    match (option, old) {
        (None, _) => "-NamedView ( Save  Restore  Delete  Rename  List ):".into(),
        (Some("Rename"), Some(_)) => "New name:".into(),
        (Some(o), _) => format!("Name of view to {}:", o.to_ascii_lowercase()),
    }
}

fn norm(v: [f64; 3]) -> Option<[f64; 3]> {
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    (l > 1e-12 && l.is_finite()).then(|| v.map(|c| c / l))
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// The camera rotation `(w, x, y, z)` whose view axes are right, up and back (-dir).
pub(crate) fn rotation_of(direction: [f64; 3], up: [f64; 3]) -> Option<[f64; 4]> {
    let d = norm(direction)?;
    let k = up[0] * d[0] + up[1] * d[1] + up[2] * d[2];
    let u = norm([0, 1, 2].map(|i| up[i] - k * d[i]))?;
    narwhal_ui_core::view_gizmo::quat_from_columns(cross(d, u), u, d.map(|c| -c))
}

impl App {
    /// One `-NamedView` action; returns the message.
    pub(super) fn named_view(&mut self, option: &str, value: &str, new: &str) -> String {
        let Some(a) = self.history.authority.as_ref() else {
            return "NamedView: no native document".into();
        };
        let mut list = a.doc.named_views().to_vec();
        let name = value.trim();
        let find = |l: &[NamedView], n: &str| l.iter().position(|v| v.name == n);
        let known = |l: &[NamedView]| {
            if l.is_empty() {
                "none".to_string()
            } else {
                l.iter()
                    .map(|v| v.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        };
        let edit = |app: &mut App, list: Vec<NamedView>| {
            let a = app.history.authority.as_mut().expect("checked");
            a.step("NamedView", |t| t.set_named_views(list))
        };
        if option == "List" {
            return if list.is_empty() {
                "NamedView: there are no named views yet (use Save)".into()
            } else {
                format!("Named views: {}", known(&list))
            };
        }
        if name.is_empty() {
            return "NamedView: a named view needs a non-blank name".into();
        }
        match option {
            "Save" => {
                if find(&list, name).is_some() {
                    return format!(
                        "NamedView: a named view called {} already exists",
                        repr(name)
                    );
                }
                let v = self.scene.document_views()[self.scene.active].clone();
                let mut saved = NamedView::new(
                    name,
                    v.parallel,
                    v.location,
                    v.direction,
                    v.up,
                    v.frustum,
                    v.target,
                );
                saved.display_mode = v.display_mode;
                list.push(saved);
                match edit(self, list) {
                    Ok(()) => format!("Saved the active view as {}", repr(name)),
                    Err(e) => format!("NamedView: {e}"),
                }
            }
            "Restore" => {
                let Some(i) = find(&list, name) else {
                    return format!(
                        "NamedView: no named view called {} (known: {})",
                        repr(name),
                        known(&list)
                    );
                };
                let v = &list[i];
                let Some(rotation) = rotation_of(v.direction, v.up) else {
                    return format!("NamedView: {} has no valid direction", repr(name));
                };
                let d = norm(v.direction).expect("checked");
                let off = [0, 1, 2].map(|k| v.target[k] - v.location[k]);
                let mut distance = off[0] * d[0] + off[1] * d[1] + off[2] * d[2];
                let c = &mut self.scene.views[self.scene.active].camera;
                if !(distance > 1e-9 && distance.is_finite()) {
                    distance = c.distance;
                }
                c.rotation = rotation;
                c.parallel = v.parallel;
                c.distance = distance;
                c.target = [0, 1, 2].map(|k| v.location[k] + d[k] * distance);
                format!("Restored {} to the active viewport", repr(name))
            }
            "Delete" => {
                let Some(i) = find(&list, name) else {
                    return format!("NamedView: no named view called {}", repr(name));
                };
                list.remove(i);
                match edit(self, list) {
                    Ok(()) => format!("Deleted the named view {}", repr(name)),
                    Err(e) => format!("NamedView: {e}"),
                }
            }
            _ => {
                let new = new.trim();
                let Some(i) = find(&list, name) else {
                    return format!("NamedView: no named view called {}", repr(name));
                };
                if new.is_empty() {
                    return "NamedView: a named view needs a non-blank name".into();
                }
                if new != name && find(&list, new).is_some() {
                    return format!(
                        "NamedView: a named view called {} already exists",
                        repr(new)
                    );
                }
                list[i].name = new.to_string();
                match edit(self, list) {
                    Ok(()) => format!("Renamed {} to {}", repr(name), repr(new)),
                    Err(e) => format!("NamedView: {e}"),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;
    use crate::camera;

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    #[test]
    fn rotation_round_trips_every_default_view() {
        for v in camera::NAMED_VIEWS {
            let n = v.rotation.iter().map(|c| c * c).sum::<f64>().sqrt();
            let q = v.rotation.map(|c| c / n);
            let d = camera::rotate(q, [0.0, 0.0, -1.0]);
            let u = camera::rotate(q, [0.0, 1.0, 0.0]);
            let r = rotation_of(d, u).unwrap();
            for axis in [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]] {
                let (p, s) = (camera::rotate(q, axis), camera::rotate(r, axis));
                assert!(
                    (0..3).all(|k| (p[k] - s[k]).abs() < 1e-9),
                    "{}: {p:?} {s:?}",
                    v.name
                );
            }
        }
    }

    #[test]
    fn save_restore_rename_delete_list() {
        let mut a = app();
        let steps = |a: &App| a.history.authority.as_ref().unwrap().doc.undo_count();
        typed(&mut a, "-NamedView\n");
        assert_eq!(
            last(&a),
            "-NamedView ( Save  Restore  Delete  Rename  List ):"
        );
        typed(&mut a, "List\n");
        assert_eq!(
            last(&a),
            "NamedView: there are no named views yet (use Save)"
        );
        let saved = *a.scene.camera();
        let n = steps(&a);
        typed(&mut a, "-NamedView\nSave\n");
        assert_eq!(last(&a), "Name of view to save:");
        typed(&mut a, "Front corner\n");
        assert_eq!(last(&a), "Saved the active view as 'Front corner'");
        assert_eq!(steps(&a), n + 1, "Save is one Undo step");
        // Move the view away, then restore it.
        a.scene.camera_mut().set_named("Front");
        a.scene.camera_mut().target = [9.0, -4.0, 2.0];
        a.scene.camera_mut().distance = 3.0;
        typed(&mut a, "-NamedView\nRestore\nFront corner\n");
        assert_eq!(last(&a), "Restored 'Front corner' to the active viewport");
        let c = a.scene.camera();
        assert_eq!(c.parallel, saved.parallel);
        assert!((c.distance - saved.distance).abs() < 1e-9);
        for k in 0..3 {
            assert!(
                (c.target[k] - saved.target[k]).abs() < 1e-9,
                "{:?}",
                c.target
            );
            assert!((c.eye()[k] - saved.eye()[k]).abs() < 1e-9);
        }
        for axis in [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0]] {
            let (p, q) = (
                camera::rotate(c.rotation, axis),
                camera::rotate(saved.rotation, axis),
            );
            assert!((0..3).all(|k| (p[k] - q[k]).abs() < 1e-9));
        }
        assert_eq!(steps(&a), n + 1, "Restore is not a document step");
        typed(&mut a, "-NamedView\nSave\nFront corner\n");
        assert_eq!(
            last(&a),
            "NamedView: a named view called 'Front corner' already exists"
        );
        typed(&mut a, "-NamedView\nRename\nFront corner\n");
        assert_eq!(last(&a), "New name:");
        typed(&mut a, "Corner\n");
        assert_eq!(last(&a), "Renamed 'Front corner' to 'Corner'");
        typed(&mut a, "-NamedView\nList\n");
        assert_eq!(last(&a), "Named views: Corner");
        typed(&mut a, "-NamedView\nDelete\nCorner\n");
        assert_eq!(last(&a), "Deleted the named view 'Corner'");
        assert!(a
            .history
            .authority
            .as_ref()
            .unwrap()
            .doc
            .named_views()
            .is_empty());
        typed(&mut a, "-NamedView\nRestore\nCorner\n");
        assert_eq!(
            last(&a),
            "NamedView: no named view called 'Corner' (known: none)"
        );
        typed(&mut a, "Undo\n");
        assert_eq!(
            a.history
                .authority
                .as_ref()
                .unwrap()
                .doc
                .named_views()
                .len(),
            1
        );
    }
}
