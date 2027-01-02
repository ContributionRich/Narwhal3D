//! SPDX-License-Identifier: GPL-3.0-or-later
//! BoxEdit (#1841): the selected objects are resized, moved and turned as one by the box
//! around them. The three edits are ONE affine matrix (`xform_affine::box_edit`), applied
//! through the transform every other command uses, so NURBS, recipes and OCCT masters
//! follow exactly, as ONE Undo step.
//!
//! * `SizeX` `SizeY` `SizeZ` -- the box's new size along each CPlane axis.
//! * `Position` -- where the centre of the box goes, in CPlane coordinates.
//! * `Rotation` -- degrees about the CPlane normal, or three angles about X, Y and Z.
//! * `Uniform=Yes` -- the three sizes keep their proportions.
//! * `Copy=Yes` -- the originals stay.
//!
//! OURS: the wording; the box lies along the CPlane the command started in and is the
//! exact one of all the objects together; its centre is what stays when only the size or
//! the angle changes; first the size, then the turns about X, Y and Z in that order, then
//! the move; with nothing changed there is no copy either; a direction in which the box
//! is flat has no size to change. Selected control points are not implemented yet.
use super::*;
use crate::commands::Effect;
use narwhal_pure_core::xform_affine as xf;

const NAME: &str = "BoxEdit";
pub(super) const SELECT: &str = "Select objects to edit by their box:";
pub(super) const READY: &str = "Edit the box. Press Enter to apply:";
const AXES: [&str; 3] = ["X", "Y", "Z"];

/// A value asked for because its option was given by name alone.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Field {
    Size(usize),
    Position,
    Rotation,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Session {
    /// The CPlane's origin and axes when the box was measured.
    frame: [P3; 4],
    /// The measured box in that frame: its size and centre.
    size: P3,
    centre: P3,
    factors: P3,
    position: P3,
    rotation: P3,
    /// The size typed last: what the others follow once `Uniform` is on.
    last: usize,
    uniform: bool,
    copy: bool,
    asking: Option<Field>,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            frame: [[0.0; 3], [1., 0., 0.], [0., 1., 0.], [0., 0., 1.]],
            size: [0.0; 3],
            centre: [0.0; 3],
            factors: [1.0; 3],
            position: [0.0; 3],
            rotation: [0.0; 3],
            last: 0,
            uniform: false,
            copy: false,
            asking: None,
        }
    }
}

/// `n` finite numbers between commas.
fn numbers(text: &str) -> Option<Vec<f64>> {
    text.split(',')
        .map(|t| t.trim().parse::<f64>().ok().filter(|v| v.is_finite()))
        .collect()
}

/// `new` unless it is `old` to within the noise of a measured box.
fn kept(old: f64, new: f64, scale: f64) -> f64 {
    if (new - old).abs() <= 1e-9 * scale.max(1.0) {
        old
    } else {
        new
    }
}

impl Session {
    pub(super) fn options(&self) -> Vec<String> {
        if self.asking.is_some() {
            return Vec::new();
        }
        let yn = |b: bool| if b { "Yes" } else { "No" };
        let mut out: Vec<String> = (0..3)
            .map(|k| format!("Size{}={}", AXES[k], num(self.shown_size(k))))
            .collect();
        out.push(format!("Position={}", xyz(self.position)));
        out.push(format!("Rotation={}", xyz(self.rotation)));
        out.push(format!("Uniform={}", yn(self.uniform)));
        out.push(format!("Copy={}", yn(self.copy)));
        out
    }

    pub(super) fn prompt(&self) -> String {
        match self.asking {
            None => READY.into(),
            Some(Field::Size(k)) => {
                format!("Size in {} <{}>:", AXES[k], num(self.shown_size(k)))
            }
            Some(Field::Position) => {
                format!("Centre of the box, x,y,z <{}>:", xyz(self.position))
            }
            Some(Field::Rotation) => format!(
                "Rotation about Z, or about X,Y,Z, in degrees <{}>:",
                xyz(self.rotation)
            ),
        }
    }

    fn shown_size(&self, k: usize) -> f64 {
        self.size[k] * self.factors[k]
    }

    /// Whether the box has no size along axis `k`.
    fn flat(&self, k: usize) -> bool {
        self.size[k] <= 1e-9
    }

    fn follow(&mut self) {
        if self.uniform {
            self.factors = [self.factors[self.last]; 3];
        }
    }

    fn set_field(&mut self, field: Field, text: &str) -> Result<(), String> {
        let bad = |what: &str| Err(format!("{NAME}: {what}, not \"{}\"", text.trim()));
        let v = numbers(text);
        match (field, v.as_deref()) {
            (Field::Size(k), _) if self.flat(k) => {
                return Err(format!(
                    "{NAME}: the box is flat in {}, so that size cannot be changed",
                    AXES[k]
                ))
            }
            (Field::Size(k), Some(&[v])) if v > 0.0 => {
                self.factors[k] = kept(1.0, v / self.size[k], 1.0);
                self.last = k;
                self.follow();
            }
            (Field::Size(k), _) => {
                return bad(&format!("Size{} must be a number above 0", AXES[k]))
            }
            (Field::Position, Some(&[x, y, z])) => {
                let c = self.centre;
                let far = c.iter().fold(1.0_f64, |m, v| m.max(v.abs()));
                let p = [x, y, z];
                self.position = [0, 1, 2].map(|k| kept(c[k], p[k], far));
            }
            (Field::Position, _) => return bad("Position must be three numbers x,y,z"),
            (Field::Rotation, Some(&[z])) => self.rotation = [0.0, 0.0, z],
            (Field::Rotation, Some(&[x, y, z])) => self.rotation = [x, y, z],
            (Field::Rotation, _) => {
                return bad("Rotation must be one angle or three angles x,y,z in degrees")
            }
        }
        Ok(())
    }

    /// One option typed; an error names what is wrong.
    fn set(&mut self, opt: &str, value: Option<String>) -> Result<(), String> {
        let flag = |v, now| yes(v, now).ok_or_else(|| format!("{NAME}: {opt} must be Yes or No"));
        let field = match opt {
            "SizeX" => Field::Size(0),
            "SizeY" => Field::Size(1),
            "SizeZ" => Field::Size(2),
            "Position" => Field::Position,
            "Rotation" => Field::Rotation,
            "Uniform" => {
                self.uniform = flag(value, self.uniform)?;
                self.follow();
                return Ok(());
            }
            "Copy" => {
                self.copy = flag(value, self.copy)?;
                return Ok(());
            }
            _ => return Err(format!("{NAME}: {opt} is not implemented yet")),
        };
        match (value, field) {
            (Some(v), _) => self.set_field(field, &v),
            (None, Field::Size(k)) if self.flat(k) => self.set_field(field, ""),
            (None, _) => {
                self.asking = Some(field);
                Ok(())
            }
        }
    }

    fn unchanged(&self) -> bool {
        self.factors == [1.0; 3]
            && self.position == self.centre
            && self.rotation.iter().all(|a| a.rem_euclid(360.0) == 0.0)
    }
}

impl App {
    /// Measures the box of `ids` along the CPlane and asks for its new values.
    pub(super) fn box_edit_begin(&mut self, ids: Vec<hd::Id>) -> Changed {
        if !self.sel_points.is_empty() {
            return self.curve_tool_end(
                format!("{NAME} of control points is not implemented yet; nothing changed"),
                false,
            );
        }
        let frame = self.scene.camera().cplane;
        let measured = match self.history.authority.as_ref() {
            Some(a) => box_in(&a.doc, &ids, &frame),
            None => return self.curve_tool_end(format!("{NAME}: no document"), false),
        };
        let [lo, hi] = match measured {
            Ok(b) => b,
            Err((id, e)) => {
                let name = self.label_of(id);
                return self.curve_tool_end(
                    format!("{NAME}: '{name}' has no box ({e}); nothing changed"),
                    false,
                );
            }
        };
        // A turned frame leaves noise where a coordinate is 0. The centre is only what the
        // edit is about, so this costs no accuracy.
        let far = lo.iter().chain(&hi).fold(1.0_f64, |m, v| m.max(v.abs()));
        let centre = [0, 1, 2].map(|k| {
            let c = (lo[k] + hi[k]) / 2.0;
            if c.abs() <= 1e-14 * far {
                0.0
            } else {
                c
            }
        });
        let r = self.crv_tool.as_mut().expect("running");
        r.first = ids.first().copied();
        r.set = ids;
        r.box_edit = Session {
            frame,
            size: sub(hi, lo),
            centre,
            position: centre,
            ..Default::default()
        };
        self.ask_curve_tool();
        quiet()
    }

    pub(super) fn box_edit_option(&mut self, opt: &str, value: Option<String>) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        if let Err(e) = r.box_edit.set(opt, value) {
            return self.curve_tool_say(e, false);
        }
        self.ask_curve_tool();
        quiet()
    }

    /// The answer to an option given by name alone; `None` when none is asked for.
    pub(super) fn box_edit_answer(&mut self, text: &str) -> Option<Changed> {
        let s = &mut self.crv_tool.as_mut()?.box_edit;
        let field = s.asking?;
        // Enter keeps the value.
        if !text.is_empty() {
            if let Err(e) = s.set_field(field, text) {
                return Some(self.curve_tool_say(e, false));
            }
        }
        s.asking = None;
        self.ask_curve_tool();
        Some(quiet())
    }

    /// At the option step: Enter applies the box.
    pub(super) fn box_edit_input(&mut self, text: &str) -> Changed {
        if text.is_empty() {
            return self.box_edit_apply();
        }
        self.curve_tool_say(
            format!("{NAME}: type an option such as SizeX=20, or press Enter to apply"),
            false,
        )
    }

    fn box_edit_apply(&mut self) -> Changed {
        let r = self.crv_tool.as_ref().expect("running");
        let (s, ids) = (r.box_edit, r.set.clone());
        if s.unchanged() {
            return self.curve_tool_end(
                format!("{NAME}: the box is as it was; nothing changed"),
                false,
            );
        }
        let Some(m) = xf::box_edit(&s.frame, s.centre, s.factors, s.rotation, s.position) else {
            return self.curve_tool_say(
                format!("{NAME}: these values make no usable box; nothing changed"),
                false,
            );
        };
        let names: Vec<String> = ids
            .iter()
            .filter_map(|id| self.scene.doc.objects.iter().find(|o| o.id == id.0))
            .map(|o| o.id_string())
            .collect();
        let count = names.len();
        let res = self.perform(Effect::Transform {
            names,
            m,
            copy: s.copy,
        });
        self.scene.rebuild();
        let verb = if s.copy {
            "copied and edited"
        } else {
            "edited"
        };
        match res {
            Ok(_) => self.curve_tool_end(
                format!(
                    "{NAME}: {verb} {count} object(s), size {}, centre {}, rotation {}",
                    xyz([0, 1, 2].map(|k| s.shown_size(k))),
                    xyz(s.position),
                    xyz(s.rotation)
                ),
                true,
            ),
            Err(e) => self.curve_tool_end(format!("{NAME}: {e}; nothing changed"), false),
        }
    }
}

/// The exact box of all of `ids` together, measured along `frame` (origin and axes).
fn box_in(
    doc: &hd::Document,
    ids: &[hd::Id],
    frame: &[P3; 4],
) -> Result<[P3; 2], (hd::Id, String)> {
    let [o, x, y, z] = *frame;
    let along_world = [x, y, z] == [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]];
    let mut turn = xf::IDENTITY;
    for (r, a) in [x, y, z].iter().enumerate() {
        turn[4 * r..4 * r + 3].copy_from_slice(a);
    }
    let at = xf::apply(&turn, o);
    let (mut lo, mut hi) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
    for id in ids {
        let b = if along_world {
            doc.placement_bounds(*id)
        } else {
            doc.placement_bounds_in(*id, &turn)
        };
        let b = b.map_err(|e| (*id, e.message().trim().to_string()))?;
        for k in 0..3 {
            lo[k] = lo[k].min(b[k] - at[k]);
            hi[k] = hi[k].max(b[k + 3] - at[k]);
        }
    }
    Ok([lo, hi])
}

#[cfg(test)]
#[path = "box_edit_tests.rs"]
mod tests;
