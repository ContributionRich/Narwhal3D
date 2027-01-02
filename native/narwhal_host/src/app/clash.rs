// SPDX-License-Identifier: GPL-3.0-or-later
//! Clash (#1987): the pairs of one object from a first set and one from a second set that are
//! no farther apart than `Distance`, each named with its distance; both objects of every pair
//! are selected at the end. A child module of `curves1` sharing its running-tool state.
//!
//! The distance is the geometry kernel's between the exact shapes, never one between display
//! triangles (`exact::closest_points`). Shapes that touch, cross or contain each other are 0
//! apart. `MarkPoints=Yes` adds the closest point on each object, one point where the two
//! coincide, all in ONE Undo step; without it the document does not change.
//!
//! OURS: a selection made before the command is the first set; both options are kept until
//! the program closes; a distance up to the kernel's own tolerance above `Distance` still
//! counts, so that objects that touch are found at 0; meshes, points, annotations and blocks
//! are refused by name; a pair the kernel cannot measure is named, and not counted as free of
//! a clash.
use super::*;
use narwhal_pure_core::coords_message::py_format_g;
use std::sync::Arc;

const NAME: &str = "Clash";
/// The kernel's own tolerance: two places closer than this are the same.
const SAME: f64 = 1e-7;

/// What is typed once and kept, on the app.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(in crate::app) struct Options {
    distance: f64,
    mark: bool,
}

impl Options {
    pub(super) fn shown(&self) -> Vec<String> {
        vec![
            format!("Distance={}", py_format_g(self.distance)),
            format!("MarkPoints={}", if self.mark { "Yes" } else { "No" }),
        ]
    }

    fn set(&mut self, opt: &str, value: Option<String>) -> Result<(), String> {
        if opt == "MarkPoints" {
            self.mark = yes(value, self.mark)
                .ok_or_else(|| format!("{NAME}: MarkPoints must be Yes or No"))?;
            return Ok(());
        }
        let typed = value.ok_or_else(|| format!("{NAME}: type Distance=<distance>"))?;
        match typed.trim().parse::<f64>() {
            Ok(d) if d.is_finite() && d >= 0.0 => self.distance = d,
            _ => return Err(format!("{NAME}: Distance must be a number, 0 or more")),
        }
        Ok(())
    }
}

pub(super) fn prompt(first: bool) -> &'static str {
    if first {
        "Select first set of objects. Press Enter when done:"
    } else {
        "Select second set of objects. Press Enter when done:"
    }
}

/// An object of a set: its exact shape and the box round it.
struct Solid {
    id: hd::Id,
    name: String,
    shape: Arc<[u8]>,
    bounds: (P3, P3),
}

/// How far apart two boxes are, 0 when they meet.
fn box_gap(a: (P3, P3), b: (P3, P3)) -> f64 {
    let gap = [0, 1, 2].map(|k| (b.0[k] - a.1[k]).max(a.0[k] - b.1[k]).max(0.0));
    gap.iter().map(|g| g * g).sum::<f64>().sqrt()
}

/// A pair that clashes: its place in each set, the distance and the closest places.
struct Pair {
    sets: [usize; 2],
    distance: f64,
    at: [P3; 2],
}

impl App {
    fn clash_shape(&self, id: hd::Id) -> Result<Solid, String> {
        let name = self.label_of(id);
        let what = match self.geometry_of(id) {
            Some(Geometry::Curve(_) | Geometry::Brep { .. } | Geometry::Solid(_)) => {
                let doc = &self.history.authority.as_ref().ok_or("no document")?.doc;
                let shape = doc
                    .exact_shape_of(id)
                    .map_err(|e| format!("'{name}' has no exact shape ({})", e.message().trim()))?;
                let bounds =
                    crate::exact::bounds_of(&shape).map_err(|e| format!("'{name}': {e}"))?;
                return Ok(Solid {
                    id,
                    name,
                    shape,
                    bounds,
                });
            }
            Some(Geometry::Mesh { .. }) => "a mesh",
            Some(Geometry::Point(_)) => "a point",
            Some(Geometry::Points(_)) => "a point cloud",
            Some(Geometry::Annotation { .. }) => "an annotation",
            Some(Geometry::Instance(_)) => "a block (explode it first)",
            None => return Err(format!("'{name}' is gone")),
        };
        Err(format!(
            "'{name}' is {what}; select curves, surfaces, polysurfaces or solids"
        ))
    }

    pub(super) fn clash_option(&mut self, opt: &str, value: Option<String>) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        if let Err(e) = r.clash.set(opt, value) {
            return self.curve_tool_say(e, false);
        }
        self.clash = r.clash;
        self.ask_curve_tool();
        quiet()
    }

    /// Enter with nothing selected.
    pub(super) fn clash_empty(&mut self) -> Changed {
        let first = self.crv_tool.as_ref().is_some_and(|r| r.set.is_empty());
        let which = if first { "first" } else { "second" };
        self.curve_tool_end(
            format!("{NAME}: the {which} set is empty; nothing was checked"),
            false,
        )
    }

    /// The two object steps: the first set, then the second, which runs the command.
    pub(super) fn clash_objects(&mut self, ids: &[hd::Id]) -> Changed {
        let r = self.crv_tool.as_ref().expect("running");
        let (first, options) = (r.set.clone(), r.clash);
        if let Some(&id) = ids.iter().find(|id| first.contains(id)) {
            let name = self.label_of(id);
            return self.curve_tool_say(
                format!("{NAME}: '{name}' is in the first set and cannot be in both"),
                false,
            );
        }
        let read = |ids: &[hd::Id]| -> Result<Vec<Solid>, String> {
            ids.iter().map(|id| self.clash_shape(*id)).collect()
        };
        let shapes = match read(ids) {
            Ok(s) => s,
            Err(e) => return self.curve_tool_say(format!("{NAME}: {e}"), false),
        };
        if first.is_empty() {
            self.scene.selected.clear();
            self.crv_tool.as_mut().expect("running").set = ids.to_vec();
            self.ask_curve_tool();
            return quiet();
        }
        match read(&first).and_then(|one| self.clash_run(&one, &shapes, options)) {
            Ok((said, changed)) => self.curve_tool_end(said, changed),
            Err(e) => self.curve_tool_end(format!("{NAME}: {e}"), false),
        }
    }

    fn clash_run(
        &mut self,
        one: &[Solid],
        two: &[Solid],
        options: Options,
    ) -> Result<(String, bool), String> {
        let mut found = Vec::new();
        let mut lines = Vec::new();
        for (i, a) in one.iter().enumerate() {
            for (j, b) in two.iter().enumerate() {
                // The boxes are measured, so they may be a little too small.
                let size = box_gap((a.bounds.0, a.bounds.0), (a.bounds.1, a.bounds.1))
                    + box_gap((b.bounds.0, b.bounds.0), (b.bounds.1, b.bounds.1));
                if box_gap(a.bounds, b.bounds) > options.distance + 1e-6 * (1.0 + size) {
                    continue;
                }
                match crate::exact::closest_points(&a.shape, &b.shape) {
                    Ok((distance, p, q)) if distance <= options.distance + SAME => {
                        found.push(Pair {
                            sets: [i, j],
                            distance,
                            at: [p, q],
                        });
                    }
                    Ok(_) => {}
                    Err(e) => lines.push(format!(
                        "'{}' and '{}' could not be measured ({e})",
                        a.name, b.name
                    )),
                }
            }
        }
        let n = found.len();
        lines.insert(
            0,
            format!(
                "{NAME}: {n} clash{} at Distance={}",
                if n == 1 { "" } else { "es" },
                py_format_g(options.distance)
            ),
        );
        let mut marks: Vec<Geometry> = Vec::new();
        let mut ids: Vec<hd::Id> = Vec::new();
        for pair in &found {
            let (a, b) = (&one[pair.sets[0]], &two[pair.sets[1]]);
            let how = if pair.distance <= SAME {
                "touch or overlap".to_string()
            } else {
                format!("are {} apart", py_format_g(pair.distance))
            };
            lines.push(format!("'{}' and '{}' {how}", a.name, b.name));
            ids.extend([a.id, b.id]);
            let [p, q] = pair.at;
            marks.push(Geometry::Point(p));
            if dist(p, q) > SAME {
                marks.push(Geometry::Point(q));
            }
        }
        let changed = options.mark && n > 0;
        if changed {
            let attrs = self.history.named(NAME, vec![None; marks.len()]);
            self.history.set_new_attrs(attrs, Vec::new());
            self.history
                .add_all(&mut self.scene.doc, marks, crate::edit::DEFAULT_COLOR)?;
            self.scene.keep_after_rebuild = ids.iter().map(|id| id.0).collect();
        }
        let objects = self.scene.doc.objects.iter().enumerate();
        self.scene.selected = objects
            .filter(|(_, o)| ids.contains(&hd::Id(o.id)))
            .map(|(k, _)| k as u32)
            .collect();
        Ok((lines.join("\n"), changed))
    }
}

#[cfg(test)]
#[path = "clash_tests.rs"]
mod tests;
